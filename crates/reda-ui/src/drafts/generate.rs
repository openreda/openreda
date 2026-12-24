//! Making records with a program of the user's:
//! which program it is, down to
//! its digests, what it is to make, and the button that runs it. Nothing runs before that is
//! clicked, and what it made goes into the draft like any other edit.

use std::collections::BTreeSet;

use egui::Ui;
use reda_engine::model::Uuid;
use serde_json::{Value, json};

use super::values::{labelled, list_named};
use super::{Do, ROWS, id_of, items, more, scrolled, text};
use crate::settings::layout;
use crate::shell::Shell;
use crate::{tr, widgets};

pub(super) const COMMAND: &str = "library.generator.run";
const REGISTER: &str = "library.generator.register";

/// The height of what the program runs and is to make, in points.
const LIST: f32 = 285.0;

/// The kinds of record there are, with their lists in a definition.
const KINDS: [(&str, &str); 10] = [
    ("part", "parts"),
    ("family", "families"),
    ("model", "models"),
    ("symbol", "symbols"),
    ("footprint", "footprints"),
    ("material", "materials"),
    ("marking", "markings"),
    ("code", "codes"),
    ("evidence", "evidence"),
    ("font", "fonts"),
];

/// A new generator being entered.
#[derive(Default)]
struct New {
    name: String,
    version: String,
    program: String,
    script: String,
}

/// The registered generators, and the draft's records.
type Known = (Vec<Value>, Vec<Record>);

#[derive(Default)]
pub(super) struct Generate {
    /// Once asked for.
    known: Option<Result<Known, String>>,
    chosen: Option<Uuid>,
    wanted: BTreeSet<(&'static str, Uuid)>,
    /// How many new records of each kind to make.
    new_records: Vec<&'static str>,
    new: Option<New>,
}

struct Record {
    kind: &'static str,
    id: Uuid,
    name: String,
}

impl Generate {
    pub(super) fn stale(&mut self) {
        self.known = None;
    }

    /// The script that was picked for the new generator.
    pub(super) fn picked(&mut self, path: String) {
        self.new.get_or_insert_default().script = path;
    }

    /// Asks for what the tab shows, once.
    pub(super) fn fill(&mut self, shell: &mut Shell, draft: Option<Uuid>) {
        if self.known.is_some() {
            return;
        }
        let mut read = || {
            let list = shell.run("library.generator.list", json!({}))?;
            let summary = shell.run("authoring.definition.get", json!({"draft": draft}))?;
            Ok((list, summary["definition"].clone()))
        };
        let known = read().map_err(|e: reda_engine::command::CommandError| e.message);
        self.known = Some(known.map(|(list, definition)| {
            let records = KINDS.iter().flat_map(|(kind, list)| {
                let rows = items(&definition, list).iter();
                rows.filter_map(|row| {
                    Some(Record {
                        kind,
                        id: id_of(&row["id"])?,
                        name: text(row, "name"),
                    })
                })
            });
            (items(&list, "generators").to_vec(), records.collect())
        }));
        let Some(Ok((generators, records))) = &self.known else {
            return;
        };
        let there = |id: &Uuid| generators.iter().any(|g| id_of(&g["id"]) == Some(*id));
        let first = || generators.first().and_then(|g| id_of(&g["id"]));
        self.chosen = self.chosen.filter(there).or_else(first);
        (self.wanted).retain(|(kind, id)| records.iter().any(|r| r.kind == *kind && r.id == *id));
    }
}

fn kind_name(kind: &str) -> String {
    match kind {
        "part" => tr!("drafts-kind-part"),
        "family" => tr!("drafts-kind-family"),
        "model" => tr!("drafts-kind-model"),
        "symbol" => tr!("drafts-kind-symbol"),
        "footprint" => tr!("drafts-kind-footprint"),
        "material" => tr!("drafts-kind-material"),
        "marking" => tr!("drafts-kind-marking"),
        "code" => tr!("drafts-kind-code"),
        "evidence" => tr!("drafts-kind-evidence"),
        _ => tr!("drafts-kind-font"),
    }
}

pub(super) fn show(ui: &mut Ui, state: &mut Generate, revision: &str) -> Option<Do> {
    layout::muted(ui, tr!("drafts-generate-intro"));
    let known = match &state.known {
        Some(Ok(known)) => known,
        Some(Err(why)) => {
            layout::error(ui, why);
            return None;
        }
        None => return None,
    };
    let (generators, records) = known;
    let mut clicked = None;
    let name = |g: &Value| format!("{} {}", text(g, "name"), text(g, "version"));
    let chosen = generators.iter().find(|g| id_of(&g["id"]) == state.chosen);
    ui.horizontal(|ui| {
        let shown = chosen.map_or_else(|| tr!("drafts-generate-none"), name);
        let list = widgets::dropdown("drafts-generator", shown.as_str())
            .width(260.0)
            .show(ui, |ui| {
                for one in generators {
                    if let Some(id) = id_of(&one["id"]) {
                        widgets::choice_value(ui, &mut state.chosen, Some(id), name(one));
                    }
                }
            });
        list_named(&list.response, &tr!("drafts-generator"), &shown);
        if ui
            .add(widgets::button(tr!("drafts-generate-new")))
            .clicked()
        {
            state.new = match state.new {
                Some(_) => None,
                None => Some(New::default()),
            };
        }
    });
    if let Some(new) = &mut state.new {
        return register(ui, new);
    }
    let chosen = chosen?;
    let problem = chosen["problem"].as_str();
    // What runs comes first, and the records below it.
    scrolled(ui, "drafts-generate", LIST, |ui| {
        program(ui, chosen);
        if let Some(problem) = problem {
            layout::error(ui, problem);
            if ui
                .add(widgets::button(tr!("drafts-generate-again")))
                .clicked()
            {
                clicked = Some(Do::Register(REGISTER, again(chosen)));
            }
        }
        layout::group(ui, &tr!("drafts-generate-what"));
        for record in records.iter().take(ROWS) {
            let key = (record.kind, record.id);
            let mut on = state.wanted.contains(&key);
            let label = format!("{}: {}", kind_name(record.kind), record.name);
            if ui.add(widgets::checkbox(&mut on, label)).changed() {
                match on {
                    true => state.wanted.insert(key),
                    false => state.wanted.remove(&key),
                };
            }
        }
        more(ui, records.len());
        for kind in &state.new_records {
            layout::text(ui, tr!("drafts-generate-new-one", kind = kind_name(kind)));
        }
    });
    ui.horizontal(|ui| {
        widgets::menu_button(tr!("drafts-generate-add")).show(ui, |ui| {
            for (kind, _) in KINDS {
                if ui.add(widgets::menu_item(kind_name(kind))).clicked() {
                    state.new_records.push(kind);
                }
            }
        });
        let any = !state.wanted.is_empty() || !state.new_records.is_empty();
        let run = widgets::button(tr!("drafts-generate-run")).primary();
        if ui.add_enabled(any && problem.is_none(), run).clicked() {
            let there = state.wanted.iter();
            let there = there.map(|(kind, id)| json!({"kind": kind, "id": id}));
            let new = state.new_records.iter().map(|kind| json!({"kind": kind}));
            let params = json!({
                "generator": state.chosen, "approval": chosen["approval"],
                "expected_revision": revision,
                "outputs": there.chain(new).collect::<Vec<Value>>(),
            });
            let said = tr!("drafts-generate-done", name = name(chosen));
            clicked = Some(Do::Edit(COMMAND, params, said));
            state.new_records.clear();
        }
    });
    clicked
}

/// Everything the program runs, each with the start of its digest.
fn program(ui: &mut Ui, generator: &Value) {
    let file = |file: &Value| {
        let digest = text(file, "sha256");
        let digest = digest.get(..12).unwrap_or_default();
        format!("{} ({digest})", text(file, "path"))
    };
    layout::text(
        ui,
        tr!(
            "drafts-generate-program",
            path = file(&generator["executable"])
        ),
    );
    if !generator["script"].is_null() {
        let path = file(&generator["script"]);
        layout::text(ui, tr!("drafts-generate-script", path = path));
    }
    for one in items(generator, "files") {
        layout::muted(ui, tr!("drafts-generate-file", path = file(one)));
    }
    for one in items(generator, "tools") {
        let line = tr!(
            "drafts-generate-tool",
            name = text(one, "name"),
            path = file(one)
        );
        layout::muted(ui, line);
    }
    let arguments = items(generator, "arguments").iter();
    let arguments: Vec<&str> = arguments.filter_map(Value::as_str).collect();
    if arguments != ["{script}"] && !arguments.is_empty() {
        let line = tr!("drafts-generate-arguments", list = arguments.join(" "));
        layout::muted(ui, line);
    }
}

/// The params that register `generator` as its files are now.
fn again(generator: &Value) -> Value {
    let paths = |list: &str| -> Vec<Value> {
        let files = items(generator, list).iter();
        files.map(|file| file["path"].clone()).collect()
    };
    let tools = items(generator, "tools").iter();
    let tools: serde_json::Map<String, Value> = tools
        .map(|tool| (text(tool, "name"), tool["path"].clone()))
        .collect();
    let mut params = json!({
        "id": generator["id"], "name": generator["name"], "version": generator["version"],
        "executable": generator["executable"]["path"], "files": paths("files"),
        "tools": tools, "arguments": generator["arguments"],
    });
    if !generator["script"].is_null() {
        params["script"] = generator["script"]["path"].clone();
    }
    params
}

/// The fields of a new generator.
fn register(ui: &mut Ui, new: &mut New) -> Option<Do> {
    let mut clicked = None;
    widgets::form("drafts-generator-new").show(ui, |ui| {
        let field = |ui: &mut Ui, typed: &mut String, name: String| {
            ui.add(widgets::form_name(&name));
            labelled(&ui.add(widgets::text_field(typed).width(360.0)), &name);
        };
        field(ui, &mut new.name, tr!("drafts-generator-name"));
        ui.end_row();
        field(ui, &mut new.version, tr!("drafts-generator-version"));
        ui.end_row();
        field(ui, &mut new.program, tr!("drafts-generator-program"));
        ui.end_row();
        field(ui, &mut new.script, tr!("drafts-generator-script"));
        let browse = widgets::button(tr!("drafts-generator-browse"));
        if ui.add(browse).clicked() {
            clicked = Some(Do::PickScript);
        }
        ui.end_row();
    });
    let typed = [&new.name, &new.version, &new.program];
    let ready = typed.iter().all(|t| !t.trim().is_empty());
    let button = widgets::button(tr!("drafts-generator-register"));
    if ui.add_enabled(ready, button).clicked() {
        let mut params = json!({
            "name": new.name, "version": new.version, "executable": new.program.trim(),
        });
        if !new.script.trim().is_empty() {
            params["script"] = json!(new.script.trim());
        }
        clicked = Some(Do::Register(REGISTER, params));
    }
    clicked
}

impl Generate {
    /// A generator was registered: it is the one to run.
    pub(super) fn registered(&mut self, id: Option<Uuid>) {
        self.new = None;
        self.chosen = id;
        self.stale();
    }
}
