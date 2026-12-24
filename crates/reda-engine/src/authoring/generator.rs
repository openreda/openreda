//! Programs of the user that make records for a draft.
//! One is registered on this PC,
//! with the digest of its executable, its script and everything else it runs. Nothing but
//! [`run`] ever starts one, with the approval of exactly those bytes, and no Library names a
//! program to start.
//!
//! A run works in a new folder of the draft: what it reads is under `in/`, and what it makes
//! under `out/`. What it made is read back like a definition somebody submits, so a program
//! that lies, stops half-way or writes elsewhere in that folder changes nothing. The folder
//! is no sandbox: the program runs as the user.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime};

use reda_command::{CommandError, Signals, UserDirs};
use reda_model::Uuid;
use reda_package::sha256_hex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::definition::{Beside, Content, Definition, Table, canonical, refusal};
use crate::fs::lock::change_json;
use crate::resolve::{files, parse_strict};

/// The generators of this user, in the data folder.
pub const FILE: &str = "generators.json";
/// The version of what REDA and a generator say to each other.
pub const INTERFACE: u64 = 1;

/// The most a generator may say, and the most of its log that is kept.
const ANSWER: usize = 64 << 20;
const LOG: usize = 64 << 10;
/// How often a run is looked at.
const POLL: Duration = Duration::from_millis(20);
/// How old a folder that a stopped REDA left behind is before it is cleared.
const LEFT: Duration = Duration::from_secs(24 * 60 * 60);
const STAGE: &str = "generate-";

/// A file by its digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PinnedFile {
    pub path: PathBuf,
    pub sha256: String,
}

/// Another program a generator starts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Tool {
    pub name: String,
    pub path: PathBuf,
    pub sha256: String,
}

/// A registered generator.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Generator {
    pub id: Uuid,
    pub name: String,
    pub version: String,
    /// The program that is started, such as Python.
    pub executable: PinnedFile,
    /// What it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<PinnedFile>,
    /// What the script loads, from its folder or one below.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<PinnedFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<Tool>,
    /// `{script}` stands for the script.
    pub arguments: Vec<String>,
}

/// `generators.json`.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    format: u64,
    generators: Vec<Generator>,
}

/// What is wrong with a generator, by its fixed name.
pub fn fault(code: &str, why: impl Into<String>) -> CommandError {
    let mut error = CommandError::rejected(why);
    error.details = Some(json!({ "diagnostic": code }));
    error
}

fn unavailable() -> CommandError {
    CommandError::unavailable("this session has no folder for the user's generators")
}

/// The registered generators, by name.
pub fn registered(dirs: Option<&UserDirs>) -> Result<Vec<Generator>, CommandError> {
    let Some(dirs) = dirs else {
        return Ok(Vec::new());
    };
    let file = dirs.data.join(FILE);
    let unreadable = |why: String| {
        let why = format!("{} can't be read: {why}", file.display());
        fault("generator.unreadable", why)
    };
    let bytes = match std::fs::read(&file) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(unreadable(e.to_string())),
    };
    let stored: Stored = serde_json::from_slice(&bytes).map_err(|e| unreadable(e.to_string()))?;
    if stored.format != 1 {
        return Err(unreadable(format!("it has format {}", stored.format)));
    }
    Ok(stored.generators)
}

/// Changes the registered generators, with no other REDA in between.
pub fn change<T>(
    dirs: Option<&UserDirs>,
    change: impl FnOnce(&mut Vec<Generator>) -> T,
) -> Result<T, CommandError> {
    let dirs = dirs.ok_or_else(unavailable)?;
    let file = dirs.data.join(FILE);
    let read = || {
        registered(Some(dirs)).map(|generators| Stored {
            format: 1,
            generators,
        })
    };
    change_json(&file, read, |stored| {
        let out = change(&mut stored.generators);
        (stored.generators).sort_by(|a, b| (&a.name, a.id).cmp(&(&b.name, b.id)));
        out
    })
}

/// The registered generator `id`.
pub fn find(dirs: Option<&UserDirs>, id: Uuid) -> Result<Generator, CommandError> {
    let found = registered(dirs)?.into_iter().find(|g| g.id == id);
    found.ok_or_else(|| {
        CommandError::not_found(format!(
            "no generator {id} is registered on this PC; library.generator.list has those that are"
        ))
    })
}

fn read(path: &Path) -> Result<Vec<u8>, CommandError> {
    std::fs::read(path).map_err(|e| {
        let why = format!("{} can't be read: {e}", path.display());
        fault("generator.missing", why)
    })
}

/// `path` with the digest it has now.
pub fn pin(path: &Path) -> Result<PinnedFile, CommandError> {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let sha256 = sha256_hex(&read(&path)?);
    Ok(PinnedFile { path, sha256 })
}

/// Where the program called `name` is: a path, or a name looked up in PATH once, now.
pub fn program(name: &Path) -> Result<PathBuf, CommandError> {
    if name.components().count() > 1 || name.is_absolute() {
        return Ok(name.to_owned());
    }
    let folders = std::env::var_os("PATH").unwrap_or_default();
    let ends: &[&str] = if cfg!(windows) { &["", "exe"] } else { &[""] };
    let found = std::env::split_paths(&folders).find_map(|folder| {
        ends.iter().find_map(|end| {
            let path = match *end {
                "" => folder.join(name),
                end => folder.join(name).with_extension(end),
            };
            path.is_file().then_some(path)
        })
    });
    found.ok_or_else(|| {
        let why = format!("no program {} is on this PC's PATH", name.display());
        fault("generator.missing", why)
    })
}

impl Generator {
    /// The digest of what is started and how: what a grant to run it is for.
    pub fn approval(&self) -> String {
        let value = json!({
            "interface": INTERFACE, "id": self.id, "executable": self.executable,
            "script": self.script, "files": self.files, "tools": self.tools,
            "arguments": self.arguments,
        });
        sha256_hex(value.to_string().as_bytes())
    }

    /// What a record says it was made by: the digest is the script's, or the program's own.
    pub fn reference(&self) -> Value {
        let source = self.script.as_ref().unwrap_or(&self.executable);
        json!({"name": self.name, "version": self.version, "digest": source.sha256})
    }

    fn pinned(&self) -> impl Iterator<Item = (&Path, &str)> {
        let files = [Some(&self.executable), self.script.as_ref()];
        let files = files.into_iter().flatten().chain(&self.files);
        let files = files.map(|f| (f.path.as_path(), f.sha256.as_str()));
        files.chain(
            self.tools
                .iter()
                .map(|t| (t.path.as_path(), t.sha256.as_str())),
        )
    }

    /// The bytes of the script and what it loads, when everything is as it was registered.
    fn unchanged(&self) -> Result<BTreeMap<PathBuf, Vec<u8>>, CommandError> {
        let mut out = BTreeMap::new();
        for (path, digest) in self.pinned() {
            let bytes = read(path)?;
            if sha256_hex(&bytes) != digest {
                let why = format!(
                    "{} isn't the file that was registered any more. Look at what changed, then \
                     register {} again",
                    path.display(),
                    self.name
                );
                return Err(fault("generator.changed", why));
            }
            if path != self.executable.path && !self.tools.iter().any(|t| t.path == path) {
                out.insert(path.to_owned(), bytes);
            }
        }
        Ok(out)
    }

    /// What keeps it from being run now.
    pub fn problem(&self) -> Option<CommandError> {
        self.unchanged().err()
    }

    /// Where each of its files goes below the run's `tool/`: as they are beside the script.
    fn placed(&self, path: &Path) -> Result<PathBuf, CommandError> {
        let folder = self.script.as_ref().and_then(|s| s.path.parent());
        let inside = folder.and_then(|folder| path.strip_prefix(folder).ok());
        let plain = |p: &&Path| {
            p.components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        };
        inside.filter(plain).map(Path::to_owned).ok_or_else(|| {
            let why = format!("{} isn't in the script's folder", path.display());
            fault("generator.invalid", why)
        })
    }

    /// Whether it can be registered like this.
    pub fn check(&self) -> Result<(), CommandError> {
        for file in &self.files {
            self.placed(&file.path)?;
        }
        let names: BTreeSet<&str> = self.tools.iter().map(|t| t.name.as_str()).collect();
        let named = !self.name.trim().is_empty() && !self.version.trim().is_empty();
        if !named || names.len() != self.tools.len() || names.contains("") {
            let why = "a generator has a name and a version, and each tool a name of its own";
            return Err(fault("generator.invalid", why));
        }
        if self.script.is_none() && self.arguments.iter().any(|a| a.contains("{script}")) {
            let why = "`arguments` has {script}, but no script is given";
            return Err(fault("generator.invalid", why));
        }
        Ok(())
    }
}

/// A record a run is asked to make.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Wanted {
    /// `symbol`, `footprint`, `part`, `family`, `model`, `material`, `font`, `marking`, `code`
    /// or `evidence`.
    pub kind: String,
    pub id: Uuid,
}

/// The kinds of record a generator makes, with the lists of a definition they are in.
pub const KINDS: [(&str, Table); 10] = [
    ("symbol", Table::Symbols),
    ("footprint", Table::Footprints),
    ("part", Table::Parts),
    ("family", Table::Families),
    ("model", Table::Models),
    ("material", Table::Materials),
    ("font", Table::Fonts),
    ("marking", Table::Markings),
    ("code", Table::Codes),
    ("evidence", Table::Evidence),
];

/// The kind of another file, which belongs to a record.
const ANOTHER_FILE: &str = "file";

pub fn table_of(kind: &str) -> Option<Table> {
    let found = KINDS.iter().find(|(name, _)| *name == kind);
    found.map(|(_, table)| *table)
}

/// A file a run read or made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Made {
    /// As in `Wanted`, or `file` for one that belongs to the record `id`.
    pub kind: String,
    pub id: Uuid,
    /// Its place below `out/`.
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

/// A file given to a run, by its place below `in/`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Given {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// The run counts as failed.
    Error,
    Warning,
    Info,
}

/// Something a generator says about what it made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Remark {
    pub severity: Severity,
    /// The record it is about.
    #[serde(default)]
    pub source: Option<Uuid>,
    /// The property, as a JSON Pointer.
    #[serde(default)]
    pub field: String,
    pub message: String,
}

/// What a generator answers.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    format: u64,
    records: Vec<Made>,
    #[serde(default)]
    diagnostics: Vec<Remark>,
}

/// What a run is asked.
pub struct Ask<'a> {
    pub generator: &'a Generator,
    /// The approval the caller has.
    pub approval: &'a str,
    /// The draft's folder, which the run gets one in.
    pub folder: &'a Path,
    pub definition: &'a Definition,
    /// The Parts of the draft, each with what it has from its family too.
    pub parts: Vec<Value>,
    pub wanted: &'a [Wanted],
    pub options: &'a Map<String, Value>,
    /// Files to copy to `in/`, by their name there.
    pub inputs: &'a BTreeMap<String, PathBuf>,
    /// How long it may take.
    pub limit: Duration,
    /// Files the draft has already, by their digest.
    pub have: &'a dyn Fn(&str) -> Option<Vec<u8>>,
}

/// What a run came to.
pub struct Done {
    pub made: Definition,
    pub content: Content,
    pub inputs: Vec<Given>,
    pub records: Vec<Made>,
    pub remarks: Vec<Remark>,
    /// The end of what it wrote to standard error.
    pub log: String,
}

/// The folder of one run. It goes with it.
struct Stage(PathBuf);

impl Stage {
    fn new(folder: &Path) -> std::io::Result<Stage> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        clear_left(folder);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let at = folder.join(format!("{STAGE}{}-{n}", crate::fs::process_id()));
        if at.exists() {
            std::fs::remove_dir_all(&at)?;
        }
        for name in ["in", "out", "tool", "tmp"] {
            std::fs::create_dir_all(at.join(name))?;
        }
        Ok(Stage(at))
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Clears the folders of runs that a REDA which stopped left behind.
fn clear_left(folder: &Path) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let old = (entry.metadata().and_then(|m| m.modified()))
            .is_ok_and(|at| SystemTime::now().duration_since(at).is_ok_and(|a| a > LEFT));
        if old && entry.file_name().to_string_lossy().starts_with(STAGE) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Runs a generator and reads what it made. Nothing is started unless everything it runs is
/// what was approved, and the draft and the Library are never written here.
pub fn run(ask: &Ask<'_>, signals: &Signals) -> Result<Done, CommandError> {
    let generator = ask.generator;
    if ask.approval != generator.approval() {
        let mut error = CommandError::conflict(format!(
            "the approval is for another program or another way to start it. Look at \
             library.generator.describe for what {} runs now",
            generator.name
        ));
        error.details = Some(json!({
            "diagnostic": "approval.stale", "expected": generator.approval(),
        }));
        return Err(error);
    }
    let scripts = generator.unchanged()?;
    let failed = |e: std::io::Error| CommandError::internal(format!("the run's folder: {e}"));
    let stage = Stage::new(ask.folder).map_err(failed)?;
    let at = |name: &str| stage.0.join(name);
    // The script that runs is the one whose digest was just worked out.
    let mut script = None;
    for (path, bytes) in &scripts {
        let to = at("tool").join(generator.placed(path)?);
        let folder = to.parent().map_or(Ok(()), std::fs::create_dir_all);
        (folder.and_then(|()| std::fs::write(&to, bytes))).map_err(failed)?;
        if generator.script.as_ref().is_some_and(|s| s.path == *path) {
            script = Some(to);
        }
    }
    let inputs = give(ask, &at("in"))?;
    let request = request(ask, &inputs);
    let arguments = generator.arguments.iter().map(|argument| match &script {
        Some(script) => argument.replace("{script}", &script.to_string_lossy()),
        None => argument.clone(),
    });
    let mut command = Command::new(&generator.executable.path);
    command
        .args(arguments)
        .current_dir(&stage.0)
        // Nothing of the user's settings changes what it makes, and it learns nothing of them.
        .env_clear()
        .env("LANG", "C.UTF-8")
        .env("PYTHONDONTWRITEBYTECODE", "1");
    for name in ["HOME", "TMPDIR", "TMP", "TEMP"] {
        command.env(name, at("tmp"));
    }
    if let Some(root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", root); // Windows programs don't start without it.
    }
    signals.report(5.0, Some(100.0), &format!("Running {}", generator.name));
    let (answer, log) = start(command, request.as_bytes(), ask.limit, signals)?;
    signals.report(60.0, Some(100.0), "Reading what it made");
    let (made, content, answer) = taken(ask, &stage.0, &answer, &log)?;
    Ok(Done {
        made,
        content,
        inputs,
        records: answer.records,
        remarks: answer.diagnostics,
        log,
    })
}

/// Copies the inputs, and the draft's definition as `definition.json`.
fn give(ask: &Ask<'_>, folder: &Path) -> Result<Vec<Given>, CommandError> {
    let mut all = BTreeMap::new();
    for (name, path) in ask.inputs {
        let bytes = std::fs::read(path).map_err(|e| {
            let why = format!("the input {} can't be read: {e}", path.display());
            fault("generator.input", why)
        })?;
        all.insert(name.clone(), bytes);
    }
    let definition = ask.definition.text().into_bytes();
    if all.insert("definition.json".into(), definition).is_some() {
        let why = "definition.json is what REDA gives itself; call the input something else";
        return Err(fault("generator.input", why));
    }
    let mut out = Vec::new();
    for (name, bytes) in all {
        let to = files::below(folder, &name).map_err(|why| fault("generator.input", why))?;
        let made = to.parent().map_or(Ok(()), std::fs::create_dir_all);
        (made.and_then(|()| std::fs::write(&to, &bytes)))
            .map_err(|e| CommandError::internal(format!("the input {name}: {e}")))?;
        out.push(Given {
            path: name,
            bytes: bytes.len() as u64,
            sha256: sha256_hex(&bytes),
        });
    }
    Ok(out)
}

/// What the generator reads on standard input.
fn request(ask: &Ask<'_>, inputs: &[Given]) -> String {
    let models = ask.definition.records.get(&Table::Models);
    let wanted = ask.wanted.iter().filter(|w| w.kind == "model");
    let sources = wanted.filter_map(|w| Some(models?.get(&w.id)?["source"].clone()));
    let tools: Map<String, Value> = (ask.generator.tools.iter())
        .map(|tool| (tool.name.clone(), json!(tool.path)))
        .collect();
    canonical(&json!({
        "format": INTERFACE,
        "generator": ask.generator.reference(),
        "sources": sources.collect::<Vec<Value>>(),
        "parts": ask.parts,
        "inputs": inputs,
        "outputs": ask.wanted,
        "options": ask.options,
        "tools": tools,
    }))
}

/// Starts it, gives it `request` and returns its answer and the end of its log.
fn start(
    mut command: Command,
    request: &[u8],
    limit: Duration,
    signals: &Signals,
) -> Result<(Vec<u8>, String), CommandError> {
    if signals.cancel.is_cancelled() {
        return Err(CommandError::cancelled());
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        // What it starts itself is stopped with it.
        command.process_group(0);
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|e| {
        let program = command.get_program().to_string_lossy();
        fault(
            "generator.missing",
            format!("{program} can't be started: {e}"),
        )
    })?;
    let _watch = Watch::over(&child);
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let ended = std::thread::scope(|scope| {
        // One that doesn't read its request, or stops early, says so by how it ends.
        scope.spawn(move || stdin.map(|mut to| to.write_all(request)));
        let answer = scope.spawn(move || stdout.map(|from| first(from, ANSWER)));
        let log = scope.spawn(move || stderr.map(|from| last(from, LOG)));
        let ended = wait(&mut child, limit, signals);
        let answer = answer.join().ok().flatten().unwrap_or_default();
        let log = log.join().ok().flatten().unwrap_or_default();
        ended.map(|status| (status, answer, log))
    });
    let (status, answer, log) = ended?;
    let log = String::from_utf8_lossy(&log).into_owned();
    if !status.success() {
        let line = log.trim().lines().last().unwrap_or("it said nothing");
        let mut error = fault(
            "generator.failed",
            format!("the generator stopped with {status}: {line}. The draft is as it was"),
        );
        error.details = Some(json!({"diagnostic": "generator.failed", "log": log}));
        return Err(error);
    }
    if answer.len() > ANSWER {
        return Err(output("its answer is over 64 MiB", &log));
    }
    Ok((answer, log))
}

/// Up to `most` bytes and one more; the rest is read and forgotten, so that the program
/// doesn't wait for ever.
fn first(mut from: impl Read, most: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let _ = (&mut from).take(most as u64 + 1).read_to_end(&mut out);
    let _ = std::io::copy(&mut from, &mut std::io::sink());
    out
}

/// The last `most` bytes.
fn last(mut from: impl Read, most: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut part = [0; 8192];
    while let Ok(n @ 1..) = from.read(&mut part) {
        out.extend_from_slice(&part[..n]);
        if out.len() > 2 * most {
            out.drain(..out.len() - most);
        }
    }
    out.drain(..out.len().saturating_sub(most));
    out
}

fn wait(
    child: &mut Child,
    limit: Duration,
    signals: &Signals,
) -> Result<std::process::ExitStatus, CommandError> {
    let from = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                // Whatever it left running would keep its pipes, and this run, open.
                stop(child);
                return Ok(status);
            }
            Ok(None) => {}
            Err(e) => {
                stop(child);
                return Err(CommandError::internal(format!("the generator: {e}")));
            }
        }
        if signals.cancel.is_cancelled() {
            stop(child);
            return Err(CommandError::cancelled());
        }
        if from.elapsed() > limit {
            stop(child);
            let why = format!(
                "the generator took over {} s and was stopped. The draft is as it was",
                limit.as_secs()
            );
            return Err(fault("generator.timeout", why));
        }
        std::thread::sleep(POLL);
    }
}

/// Ends the program when REDA itself is ended, which leaves nobody to stop it: a shell that
/// waits for a pipe only REDA holds. Windows ends a console's programs together.
struct Watch(Option<Child>);

impl Watch {
    #[cfg(unix)]
    fn over(child: &Child) -> Watch {
        use std::os::unix::process::CommandExt as _;
        let mut watch = Command::new("/bin/sh");
        watch
            .args(["-c", "read -r _; kill -KILL -- \"-$0\""])
            .arg(child.id().to_string())
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        Watch(watch.spawn().ok())
    }

    #[cfg(not(unix))]
    fn over(_: &Child) -> Watch {
        Watch(None)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(watch) = &mut self.0 {
            // Before its pipe closes, which would make it act.
            let _ = watch.kill();
            let _ = watch.wait();
        }
    }
}

/// Ends the program and what it started.
fn stop(child: &mut Child) {
    let id = child.id().to_string();
    let mut all = match cfg!(windows) {
        true => {
            let mut all = Command::new("taskkill");
            all.args(["/T", "/F", "/PID", &id]);
            all
        }
        false => {
            let mut all = Command::new("kill");
            all.args(["-KILL", "--", &format!("-{id}")]);
            all
        }
    };
    let quiet = all
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _ = quiet.status();
    let _ = child.kill();
    let _ = child.wait();
}

/// What it made can't be used.
fn output(why: &str, log: &str) -> CommandError {
    let mut error = fault(
        "generator.output",
        format!("what the generator made can't be used: {why}. The draft is as it was"),
    );
    error.details = Some(json!({"diagnostic": "generator.output", "log": log}));
    error
}

/// Reads what is in `out/`: exactly the files the answer names, each with the digest it
/// says, and exactly the records that were asked for.
fn taken(
    ask: &Ask<'_>,
    stage: &Path,
    answer: &[u8],
    log: &str,
) -> Result<(Definition, Content, Answer), CommandError> {
    let bad = |why: String| output(&why, log);
    let value = parse_strict(answer).map_err(|why| bad(format!("its answer {why}")))?;
    let said = value["format"].as_u64();
    if said != Some(INTERFACE) {
        let said = said.map_or("no format".to_owned(), |n| format!("format {n}"));
        return Err(bad(format!(
            "it answers in {said}, and this REDA reads format {INTERFACE}"
        )));
    }
    let answer: Answer =
        serde_json::from_value(value).map_err(|e| bad(format!("its answer: {e}")))?;
    debug_assert_eq!(answer.format, INTERFACE);
    if let Some(error) = (answer.diagnostics.iter()).find(|d| d.severity == Severity::Error) {
        return Err(bad(format!("it says {}", error.message)));
    }
    let out = stage.join("out");
    let mut paths = BTreeSet::new();
    for one in &answer.records {
        if !paths.insert(one.path.as_str()) {
            return Err(bad(format!("{} is in its answer twice", one.path)));
        }
        let bytes = files::read(&out, &one.path).map_err(bad)?;
        let bytes = bytes.ok_or_else(|| bad(format!("{} isn't there", one.path)))?;
        if bytes.len() as u64 != one.bytes || sha256_hex(&bytes) != one.sha256 {
            let why = format!("{} isn't the file its answer describes", one.path);
            return Err(bad(why));
        }
    }
    let there = files::tree(stage, "out").map_err(bad)?;
    if let Some(other) = there.iter().find(|file| !paths.contains(file.as_str())) {
        return Err(bad(format!(
            "it made {other}, which its answer doesn't name"
        )));
    }
    let wanted: BTreeSet<(&str, Uuid)> =
        ask.wanted.iter().map(|w| (w.kind.as_str(), w.id)).collect();
    let mut found = BTreeSet::new();
    let mut lists: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
    let mut packages = Vec::new();
    for one in answer.records.iter().filter(|r| r.kind != ANOTHER_FILE) {
        let key = (one.kind.as_str(), one.id);
        let table = table_of(&one.kind).filter(|_| wanted.contains(&key));
        let Some(table) = table else {
            let why = format!("nobody asked for the {} {}", one.kind, one.id);
            return Err(bad(why));
        };
        if !found.insert(key) {
            return Err(bad(format!("it made the {} {} twice", one.kind, one.id)));
        }
        let bytes = files::read(&out, &one.path)
            .map_err(bad)?
            .unwrap_or_default();
        let record = parse_strict(&bytes).map_err(|why| bad(format!("{} {why}", one.path)))?;
        if table.id(&record) != Some(one.id) {
            let why = format!("{} isn't the {} {}", one.path, one.kind, one.id);
            return Err(bad(why));
        }
        provenance(ask.generator, table, &record).map_err(bad)?;
        packages.extend(record["package"].as_str().map(str::to_owned));
        lists.entry(table.name()).or_default().push(record);
    }
    if let Some((kind, id)) = wanted.difference(&found).next() {
        return Err(bad(format!("it didn't make the {kind} {id}")));
    }
    let mut resources = Vec::new();
    for one in answer.records.iter().filter(|r| r.kind == ANOTHER_FILE) {
        if !found.iter().any(|(_, id)| *id == one.id) {
            return Err(bad(format!(
                "{} is for {}, which it didn't make",
                one.path, one.id
            )));
        }
        let packed = |folder: &String| {
            let rest = one.path.strip_prefix(folder.as_str());
            rest.is_some_and(|rest| rest.starts_with('/'))
        };
        if !packages.iter().any(packed) {
            resources.push(json!({"sha256": one.sha256, "path": one.path}));
        }
    }
    let mut value = json!({"format": super::definition::FORMAT, "resources": resources});
    for (name, rows) in lists {
        value[name] = rows.into();
    }
    let beside = Beside {
        folder: Some(&out),
        have: ask.have,
    };
    let (made, content) = Definition::submitted(value, &beside).map_err(|wrong| {
        let mut error = refusal(&wrong);
        error.message = format!("what the generator made can't be used: {}", error.message);
        error
    })?;
    Ok((made, content, answer))
}

/// A Model or a family names what made it, and that must be this generator.
fn provenance(generator: &Generator, table: Table, record: &Value) -> Result<(), String> {
    let (said, needed) = match table {
        Table::Models => (&record["source"]["construction"]["generator"], true),
        Table::Families => (&record["generator"], false),
        _ => return Ok(()),
    };
    if *said == generator.reference() || (!needed && said.is_null()) {
        return Ok(());
    }
    Err(format!(
        "it says it was made by {said}, not by {}",
        generator.reference()
    ))
}
