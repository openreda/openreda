//! `library.generator.*`: registering a program of the user's, seeing what it would run, and
//! running it for a draft.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use reda_command::permission::{Permission, Place};
use reda_command::{Command, CommandError, Context, Kind, Meta, Need, Places, Registry};
use reda_model::Uuid;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::draft::{pins_fit, taken_up};
use super::{Edited, author, edits, find};
use crate::authoring::family::resolved_parts;
use crate::authoring::folder;
use crate::authoring::generator::{
    self, Generator, Given, INTERFACE, KINDS, Made, PinnedFile, Remark, Tool, Wanted, fault,
    table_of,
};
use crate::authoring::patch::diff;

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(List);
    registry.add(Describe);
    registry.add(Register);
    registry.add(Remove);
    registry.add(Run);
}

const fn meta(id: &'static str, title: &'static str, description: &'static str) -> Meta {
    Meta {
        id,
        title,
        description,
        category: "library",
        icon: "part_edit",
        kind: Kind::File,
    }
}

/// A registered generator, and whether it can run.
#[derive(Debug, Serialize, JsonSchema)]
struct Described {
    #[serde(flatten)]
    generator: Generator,
    /// The digest of all it runs and how. A run needs it, and so does the grant for one.
    approval: String,
    /// Why it can't run now: a file that is missing or that changed since.
    problem: Option<String>,
}

impl From<Generator> for Described {
    fn from(generator: Generator) -> Described {
        Described {
            approval: generator.approval(),
            problem: generator.problem().map(|e| e.message),
            generator,
        }
    }
}

struct List;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListParams {}

#[derive(Debug, Serialize, JsonSchema)]
struct ListResult {
    generators: Vec<Described>,
}

impl Command for List {
    const META: Meta = meta(
        "library.generator.list",
        "List Generators",
        "Lists the programs registered on this PC that make records for a draft, with \
         everything each would run. Nothing is started.",
    );
    type Params = ListParams;
    type Output = ListResult;

    fn needs(&self, _: &Value) -> Vec<Need> {
        vec![Need::own(Permission::Read)]
    }

    fn run(&self, cx: &mut Context<'_>, _: ListParams) -> Result<ListResult, CommandError> {
        let found = generator::registered(cx.user_dirs())?;
        Ok(ListResult {
            generators: found.into_iter().map(Described::from).collect(),
        })
    }
}

struct Describe;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GeneratorParams {
    generator: Uuid,
}

#[derive(Debug, Serialize, JsonSchema)]
struct DescribeResult {
    #[serde(flatten)]
    described: Described,
    /// The version of the request it reads and the answer it gives.
    interface: u64,
    /// The kinds of record a run can ask for.
    kinds: Vec<&'static str>,
}

impl Command for Describe {
    const META: Meta = meta(
        "library.generator.describe",
        "Describe Generator",
        "Returns what a registered generator runs: the executable, the script, the files and \
         tools it uses, each with its digest, its arguments, and the `approval` that a run and \
         a grant are for. Nothing is started.",
    );
    type Params = GeneratorParams;
    type Output = DescribeResult;

    fn needs(&self, _: &Value) -> Vec<Need> {
        vec![Need::own(Permission::Read)]
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: GeneratorParams,
    ) -> Result<DescribeResult, CommandError> {
        Ok(DescribeResult {
            described: generator::find(cx.user_dirs(), p.generator)?.into(),
            interface: INTERFACE,
            kinds: KINDS.iter().map(|(kind, _)| *kind).collect(),
        })
    }
}

struct Register;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RegisterParams {
    /// The registered generator to change; a new one when left out.
    #[serde(default)]
    id: Option<Uuid>,
    name: String,
    version: String,
    /// The program to start: a path, or a name that is looked up in PATH now.
    executable: PathBuf,
    /// The script it runs.
    #[serde(default)]
    script: Option<PathBuf>,
    /// Every other file the script loads, in its folder or below.
    #[serde(default)]
    files: Vec<PathBuf>,
    /// Other programs it starts, by the name it asks for them.
    #[serde(default)]
    tools: BTreeMap<String, PathBuf>,
    /// `{script}` stands for the script. Defaults to only that.
    #[serde(default)]
    arguments: Option<Vec<String>>,
}

impl Command for Register {
    const META: Meta = meta(
        "library.generator.register",
        "Register Generator",
        "Registers a program on this PC that makes records for a draft, with the digest of \
         everything it runs. It isn't started, and registering it allows nobody to. When one \
         of its files changes, register it again under the same `id`; whoever may run it then \
         has to be allowed again.",
    );
    type Params = RegisterParams;
    type Output = Described;

    fn paths(&self) -> &'static [&'static str] {
        &["script", "files"]
    }

    fn needs(&self, params: &Value) -> Vec<Need> {
        let mut needs = vec![Need::own(Permission::FileWrite)];
        needs.extend(Need::reads(params, &["script"]));
        needs.extend(Need::reads_each(params, "files"));
        let tools = params["tools"].as_object();
        let programs = tools.into_iter().flat_map(|tools| tools.values());
        for name in programs.chain(params.get("executable")) {
            // A name is of the program that PATH gives; one that isn't there is refused later.
            let Some(name) = name.as_str().map(Path::new) else {
                continue;
            };
            let path = generator::program(name).unwrap_or_else(|_| name.to_owned());
            needs.push(Need::new(Permission::FileRead, Place::Path(path)));
        }
        needs
    }

    fn run(&self, cx: &mut Context<'_>, p: RegisterParams) -> Result<Described, CommandError> {
        let places = Places::of(cx.session()?);
        let pin = |path: &PathBuf| generator::pin(path);
        let program = |name: &Path| places.sure(&generator::program(name)?);
        let tool = |(name, path): (&String, &PathBuf)| {
            let PinnedFile { path, sha256 } = generator::pin(&program(path)?)?;
            let name = name.clone();
            Ok(Tool { name, path, sha256 })
        };
        let arguments = p.arguments.unwrap_or_else(|| match p.script {
            Some(_) => vec!["{script}".to_owned()],
            None => Vec::new(),
        });
        let made = Generator {
            id: p.id.unwrap_or_else(|| cx.new_id()),
            name: p.name.trim().to_owned(),
            version: p.version.trim().to_owned(),
            executable: pin(&program(&p.executable)?)?,
            script: p.script.as_ref().map(pin).transpose()?,
            files: p.files.iter().map(pin).collect::<Result<_, _>>()?,
            tools: (p.tools.iter().map(tool)).collect::<Result<_, CommandError>>()?,
            arguments,
        };
        made.check()?;
        generator::change(cx.user_dirs(), |all| {
            all.retain(|g| g.id != made.id);
            all.push(made.clone());
        })?;
        Ok(made.into())
    }
}

struct Remove;

#[derive(Debug, Serialize, JsonSchema)]
struct Removed {
    generator: Uuid,
}

impl Command for Remove {
    const META: Meta = meta(
        "library.generator.remove",
        "Remove Generator",
        "Forgets a registered generator. Its own files stay, and so does what it made.",
    );
    type Params = GeneratorParams;
    type Output = Removed;

    fn needs(&self, _: &Value) -> Vec<Need> {
        vec![Need::own(Permission::FileWrite)]
    }

    fn run(&self, cx: &mut Context<'_>, p: GeneratorParams) -> Result<Removed, CommandError> {
        generator::find(cx.user_dirs(), p.generator)?;
        generator::change(cx.user_dirs(), |all| all.retain(|g| g.id != p.generator))?;
        Ok(Removed {
            generator: p.generator,
        })
    }
}

/// A record to make.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Output {
    /// `symbol`, `footprint`, `part`, `family`, `model`, `material`, `font`, `marking`, `code`
    /// or `evidence`.
    kind: String,
    /// The record's UUID, which it keeps however often it is made. A new one when left out.
    #[serde(default)]
    id: Option<Uuid>,
}

struct Run;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RunParams {
    generator: Uuid,
    /// From `library.generator.describe`: what is allowed to run. Refused when it would run
    /// anything else now.
    approval: String,
    draft: Uuid,
    /// The revision of the draft it is run for. Refused with `conflict` when the draft has
    /// another now, or gets one meanwhile.
    expected_revision: String,
    /// The records to make: exactly these.
    outputs: Vec<Output>,
    /// Passed on to it.
    #[serde(default)]
    options: Map<String, Value>,
    /// Files for it to read, by the name each gets in its folder.
    #[serde(default)]
    inputs: BTreeMap<String, PathBuf>,
    /// The longest it may take, up to a day.
    #[serde(default = "minutes")]
    #[schemars(range(min = 1, max = 86_400))]
    timeout_s: u64,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

fn minutes() -> u64 {
    600
}

#[derive(Debug, Serialize, JsonSchema)]
struct RunResult {
    #[serde(flatten)]
    edited: Edited,
    receipt: Receipt,
    /// What the generator says about what it made.
    remarks: Vec<Remark>,
    /// The end of what it wrote to standard error.
    log: String,
}

/// What was run, on what, and what came of it.
#[derive(Debug, Serialize, JsonSchema)]
struct Receipt {
    generator: Uuid,
    name: String,
    version: String,
    approval: String,
    inputs: Vec<Given>,
    records: Vec<Made>,
}

impl Command for Run {
    const META: Meta = meta(
        "library.generator.run",
        "Run Generator",
        "Starts a registered generator for a draft, in a folder of its own, and puts the \
         records it made in the draft for somebody to review and accept. It needs the \
         permission to run this very `approval`: the user at the app has it, an agent only \
         when the user granted it. When it fails, is stopped, or makes anything but the \
         `outputs` asked for, the draft stays as it was. The Library is never changed.",
    );
    type Params = RunParams;
    type Output = RunResult;

    fn paths(&self) -> &'static [&'static str] {
        &["inputs", "path"]
    }

    fn needs(&self, params: &Value) -> Vec<Need> {
        let mut needs = edits(params);
        needs.extend(Need::reads_each(params, "inputs"));
        needs.push(Need {
            candidate: params["approval"].as_str().map(str::to_owned),
            ..Need::own(Permission::GeneratorRun)
        });
        needs
    }

    fn run(&self, cx: &mut Context<'_>, p: RunParams) -> Result<RunResult, CommandError> {
        let author = author(cx)?;
        let generator = generator::find(cx.user_dirs(), p.generator)?;
        let mut wanted = BTreeSet::new();
        for (i, output) in p.outputs.into_iter().enumerate() {
            if table_of(&output.kind).is_none() {
                let why = format!("a generator makes no {:?}", output.kind);
                return Err(CommandError::invalid_params(
                    &format!("/outputs/{i}/kind"),
                    why,
                ));
            }
            let id = output.id.unwrap_or_else(|| cx.new_id());
            wanted.insert(Wanted {
                kind: output.kind,
                id,
            });
        }
        if wanted.is_empty() {
            let why = "say which records it is to make";
            return Err(CommandError::invalid_params("/outputs", why));
        }
        let (mut draft, bench) = find(cx, p.draft, p.path.as_deref())?;
        draft.expect(&p.expected_revision)?;
        let before = draft.definition(None)?;
        let library = bench.library.as_ref().map(|(root, _)| root.as_path());
        let wanted: Vec<Wanted> = wanted.into_iter().collect();
        let folder = draft.folder.clone();
        let done = generator::run(
            &generator::Ask {
                generator: &generator,
                approval: &p.approval,
                folder: &folder,
                definition: &before,
                parts: resolved_parts(library, &before)?,
                wanted: &wanted,
                options: &p.options,
                inputs: &p.inputs,
                limit: Duration::from_secs(p.timeout_s.clamp(1, 86_400)),
                have: &|digest| draft.content(digest),
            },
            &bench.tools.signals,
        )?;
        let mut after = before.clone();
        for (table, id, value) in done.made.iter() {
            if before.get(id).is_some_and(|(there, _)| there != table) {
                let why = format!("the draft has another kind of record {id}");
                return Err(fault("identity.duplicate", why));
            }
            after.put(table, id, value.clone());
        }
        after.resources.extend(done.made.resources.clone());
        after.resources = folder::named(&after, &|digest| {
            let made = done.content.get(digest).cloned();
            made.or_else(|| draft.content(digest))
        });
        pins_fit(&bench, &after)?;
        if bench.tools.signals.cancel.is_cancelled() {
            return Err(CommandError::cancelled());
        }
        // The draft was free while it ran. Whoever edited it meanwhile isn't overwritten.
        let held = draft.hold()?;
        draft.expect(&p.expected_revision)?;
        let changed = diff(&before, &after);
        if after != before {
            let mut against = taken_up(&bench, &after)?;
            against.retain(|id, _| before.get(*id).is_none());
            draft.advance(&held, &after, &done.content, against, ("generate", &author))?;
        }
        drop(held);
        Ok(RunResult {
            edited: Edited::of(&draft, &bench, changed)?,
            receipt: Receipt {
                generator: generator.id,
                name: generator.name,
                version: generator.version,
                approval: p.approval,
                inputs: done.inputs,
                records: done.records,
            },
            remarks: done.remarks,
            log: done.log,
        })
    }
}
