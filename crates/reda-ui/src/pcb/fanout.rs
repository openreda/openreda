//! The Fanout window:
//! Route » Fanout… and the Footprint and Pad context menus
//! open it on the selected Footprints and Pads (`pcb.fanout.window`). Prototype scene
//! `fanout-dialog`, variant A; scene `fanout-result`, variant C then B.
//!
//! - **A movable, resizable window** beside the canvas, non-modal, so the live preview on
//!   the board stays in view ([`window`]). Each choice is a drawn tile ([`drawings`]): the
//!   style, the `rows` direction, the `bga` direction and the Via Type.
//! - **The live preview** is `pcb.fanout.preview` with the window's settings. It runs on
//!   a copy of the Project on a thread of its own ([`reda_engine::Engine::detach`]), so a
//!   large selection never holds the window up, and it is not journalled: it adds no
//!   Command. It starts once the settings have rested for [`PAUSE`]; a change while one
//!   runs leaves its result unused, and the next starts when it ends. An edit to the board
//!   starts it again.
//! - **Apply** runs one `pcb.fanout.add` with the same params, keeps the settings as the
//!   `pcb.fanout.*` Preferences (which only this window reads) and closes the window. When
//!   the preview of those settings took over a second, the add is expected to take as
//!   long: the window shows the wait cursor for a frame, then runs it.
//! - **After Apply** a result card on the canvas gives the counts, every skipped Pad is
//!   tagged on the board ([`board`]), and **List in Messages** lists them in the Messages
//!   panel, grouped by reason. Both stay until the board changes or the card is closed.

mod board;
mod drawings;
mod window;

use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use reda_engine::Finished;
use reda_engine::command::{Command, CommandError, Context, Kind, Meta, Registry, Signals};
use reda_engine::model::geom::{Nm, Point};
use reda_engine::model::{PadRef, Scope, Severity, Uuid, ViaDiameter};
use reda_engine::pcb::fanout::{
    AutoPick, BgaDirection, Direction, NetsFilter, Reason, Skipped, Style,
};
use reda_engine::preferences::FanoutPreferences;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub use board::draw;
pub use window::{counts, id as window_id, show};

use crate::messages::{Note, NoteGroup};
use crate::shell::Shell;
use crate::tr;

/// The Command that opens the window.
pub const WINDOW: &str = "pcb.fanout.window";

/// How long the settings rest before the preview runs again, in seconds.
pub const PAUSE: f64 = 0.150;

/// The distance the typed field starts at while `minimum` is on: the prototype's.
const TYPED: Nm = Nm(600_000);

/// The source of the Messages rows List in Messages adds.
pub const SOURCE: &str = "fanout";

/// The reasons in the order the window, the card and Messages give them: the ones to look
/// at first, then the two that are by design.
pub const REASONS: [Reason; 5] = [
    Reason::NoRoom,
    Reason::NoNet,
    Reason::CopperAttached,
    Reason::FilteredOut,
    Reason::OuterRows,
];

/// Whether a reason is by design, so its Pads are tagged in bulk and its Messages group
/// starts shut.
pub fn by_design(reason: Reason) -> bool {
    matches!(reason, Reason::FilteredOut | Reason::OuterRows)
}

/// A reason as a heading: "No room".
pub fn reason_label(reason: Reason) -> String {
    match reason {
        Reason::NoRoom => tr!("fanout-reason-no-room"),
        Reason::NoNet => tr!("fanout-reason-no-net"),
        Reason::CopperAttached => tr!("fanout-reason-copper"),
        Reason::FilteredOut => tr!("fanout-reason-filtered"),
        Reason::OuterRows => tr!("fanout-reason-outer-rows"),
    }
}

/// A reason in a running line: "no room".
pub fn reason_short(reason: Reason) -> String {
    match reason {
        Reason::NoRoom => tr!("fanout-short-no-room"),
        Reason::NoNet => tr!("fanout-short-no-net"),
        Reason::CopperAttached => tr!("fanout-short-copper"),
        Reason::FilteredOut => tr!("fanout-short-filtered"),
        Reason::OuterRows => tr!("fanout-short-outer-rows"),
    }
}

/// What a reason means, for the heading that sums it up.
pub fn reason_note(reason: Reason) -> String {
    match reason {
        Reason::NoRoom => tr!("fanout-note-no-room"),
        Reason::NoNet => tr!("fanout-note-no-net"),
        Reason::CopperAttached => tr!("fanout-note-copper"),
        Reason::FilteredOut => tr!("fanout-note-filtered"),
        Reason::OuterRows => tr!("fanout-note-outer-rows"),
    }
}

/// A target of the run: a Footprint, standing for all its Pads, or one Pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Target {
    /// A Footprint instance by UUID.
    Footprint(Uuid),
    /// A Footprint Pad as `{footprint, pad}`.
    Pad(PadRef),
}

impl Target {
    /// The Footprint it is on.
    pub fn footprint(self) -> Uuid {
        match self {
            Target::Footprint(f) => f,
            Target::Pad(p) => p.footprint,
        }
    }
}

/// What the window holds: everything `pcb.fanout.add` takes but the targets.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub nets: NetsFilter,
    pub style: Style,
    pub rows_direction: Direction,
    /// The typed Pad-to-Via distance; `None` is `minimum`.
    pub distance: Option<Nm>,
    pub stagger: bool,
    pub bga_direction: BgaDirection,
    pub skip_outer_rows: bool,
    /// The Via Type named; `None` is the one the Track Tool would start with.
    pub via_type: Option<Uuid>,
}

impl Settings {
    /// The settings the Preferences keep.
    pub fn from_preferences(p: &FanoutPreferences) -> Settings {
        Settings {
            nets: p.nets,
            style: p.style,
            rows_direction: p.rows.direction,
            distance: p.rows.distance.map(|l| l.0),
            stagger: p.rows.stagger,
            bga_direction: p.bga.direction,
            skip_outer_rows: p.bga.skip_outer_rows,
            via_type: p.via_type,
        }
    }

    /// The params of `pcb.fanout.add` and `pcb.fanout.preview` for `targets`.
    pub fn params(&self, targets: &[Target]) -> Value {
        let distance = match self.distance {
            Some(d) => json!(d.0),
            None => json!("minimum"),
        };
        let mut params = json!({
            "targets": targets,
            "nets": self.nets,
            "style": self.style,
            "rows": {"direction": self.rows_direction, "distance": distance,
                     "stagger": self.stagger},
            "bga": {"direction": self.bga_direction, "skip_outer_rows": self.skip_outer_rows},
        });
        if let Some(via_type) = self.via_type {
            params["via_type"] = json!(via_type);
        }
        params
    }

    /// The `pcb.fanout.*` Preferences that keep these settings, each with its value.
    fn preferences(&self) -> [(&'static str, Value); 8] {
        [
            ("pcb.fanout.nets", json!(self.nets)),
            ("pcb.fanout.style", json!(self.style)),
            ("pcb.fanout.rows.direction", json!(self.rows_direction)),
            (
                "pcb.fanout.rows.distance",
                self.distance.map_or(Value::Null, |d| json!(d.0)),
            ),
            ("pcb.fanout.rows.stagger", json!(self.stagger)),
            ("pcb.fanout.bga.direction", json!(self.bga_direction)),
            (
                "pcb.fanout.bga.skip_outer_rows",
                json!(self.skip_outer_rows),
            ),
            (
                "pcb.fanout.via_type",
                self.via_type.map_or(Value::Null, |v| json!(v)),
            ),
        ]
    }
}

/// A proposed Track, as the preview gives it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct TrackShape {
    pub from: Point,
    pub to: Point,
    pub width: Nm,
}

/// A proposed Via, as the preview gives it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ViaShape {
    pub at: Point,
    pub diameter: ViaDiameter,
    pub hole: Nm,
}

/// What `pcb.fanout.preview` returned.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Planned {
    pub fanned_out: Vec<PadRef>,
    pub tracks: Vec<TrackShape>,
    pub vias: Vec<ViaShape>,
    pub skipped: Vec<Skipped>,
    #[serde(default)]
    pub auto: Vec<AutoPick>,
}

/// A finished preview, for the params and board it was run on.
#[derive(Clone, Debug)]
pub struct Preview {
    pub params: Value,
    /// The board's undo state it was run on ([`revision`]).
    pub revision: u64,
    /// The plan, or why the run was refused.
    pub outcome: Result<Planned, String>,
    /// How long it took.
    pub took: Duration,
}

/// A preview running on its own thread.
struct Running {
    params: Value,
    revision: u64,
    started: Instant,
    thread: JoinHandle<Finished>,
}

/// The open window.
pub struct FanoutWindow {
    /// The board.
    pub document: Uuid,
    pub targets: Vec<Target>,
    pub settings: Settings,
    /// The typed distance as the field shows it, in mm.
    pub typed: String,
    /// When the settings last changed, in the window's seconds.
    changed: f64,
    /// The last preview that finished.
    pub preview: Option<Preview>,
    running: Option<Running>,
    /// Apply was pressed for a run expected to be slow: it runs next frame, after the
    /// wait cursor has shown.
    apply_next: bool,
    /// Why Apply failed.
    pub error: Option<String>,
}

impl FanoutWindow {
    /// The params the window's settings make.
    pub fn params(&self) -> Value {
        self.settings.params(&self.targets)
    }

    /// The preview for the settings and the board as they are now, once it has finished.
    pub fn current(&self, revision: u64) -> Option<&Preview> {
        self.preview
            .as_ref()
            .filter(|p| p.revision == revision && p.params == self.params())
    }

    /// The last finished preview's plan, whatever it was run on: what the window and the
    /// board show while the next one runs.
    pub fn shown(&self) -> Option<&Planned> {
        self.preview.as_ref()?.outcome.as_ref().ok()
    }

    /// Whether a preview is running.
    pub fn running(&self) -> bool {
        self.running.is_some()
    }

    /// Notes a change to the settings at `now`: the preview waits for the pause.
    pub fn changed_at(&mut self, now: f64) {
        self.changed = now;
    }
}

/// The result of an Apply, shown until the board changes or the card is closed.
#[derive(Clone, Debug, PartialEq)]
pub struct Applied {
    pub document: Uuid,
    /// The board's undo state right after the add.
    pub revision: u64,
    pub fanned: usize,
    pub skipped: Vec<Skipped>,
}

/// The window, the last result and the pending opening. View state.
pub struct FanoutState {
    pub window: Option<FanoutWindow>,
    pub applied: Option<Applied>,
    /// How long a run may be expected to take before Apply shows the wait cursor.
    pub slow: Duration,
    /// A Command asked to open the window on these targets.
    opening: Option<(Uuid, Vec<Target>)>,
}

impl Default for FanoutState {
    fn default() -> FanoutState {
        FanoutState {
            window: None,
            applied: None,
            slow: Duration::from_secs(1),
            opening: None,
        }
    }
}

/// Adds `pcb.fanout.window`. The Shell does this for its engine.
pub fn register_all(registry: &mut Registry) {
    registry.add(OpenWindow);
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenParams {
    /// Footprint instances by UUID (each stands for all its Pads) and Pads as
    /// `{footprint, pad}`.
    pub targets: Vec<Target>,
}

/// Done.
#[derive(Serialize, JsonSchema)]
pub struct Opened {}

struct OpenWindow;

impl Command for OpenWindow {
    const META: Meta = Meta {
        id: WINDOW,
        title: "Fanout…",
        description: "Opens the Fanout window on the given Footprints and Pads: the Nets \
                      filter, the style and its settings and the Via Type as drawn tiles, \
                      with the result previewed live on the board (`pcb.fanout.preview`). \
                      Apply runs one `pcb.fanout.add`. Without the window, run \
                      `pcb.fanout.add` itself.",
        category: "pcb",
        icon: "via",
        kind: Kind::View,
    };
    type Params = OpenParams;
    type Output = Opened;

    fn run(&self, cx: &mut Context<'_>, p: OpenParams) -> Result<Opened, CommandError> {
        if p.targets.is_empty() {
            return Err(CommandError::invalid_params(
                "/targets",
                "give at least one Footprint or Pad",
            ));
        }
        let pcb = cx
            .project()?
            .pcb()
            .ok_or_else(|| CommandError::unavailable("the Project has no PCB Document"))?;
        for (i, target) in p.targets.iter().enumerate() {
            let known = match *target {
                Target::Footprint(f) => pcb.footprint(f).is_some(),
                Target::Pad(pad) => pcb.footprint_pad(pad).is_some(),
            };
            if !known {
                return Err(CommandError::invalid_params(
                    &format!("/targets/{i}"),
                    "no such Footprint or Pad on the board",
                ));
            }
        }
        let document = pcb.uuid;
        cx.view::<FanoutState>()?.opening = Some((document, p.targets));
        Ok(Opened {})
    }
}

fn state(shell: &Shell) -> Option<&FanoutState> {
    shell.engine().view().get::<FanoutState>()
}

/// The window and the last result, to read and drive them.
pub fn state_mut(shell: &mut Shell) -> Option<&mut FanoutState> {
    shell.engine_mut().view_mut().get_mut::<FanoutState>()
}

/// The open window.
pub fn window(shell: &Shell) -> Option<&FanoutWindow> {
    state(shell)?.window.as_ref()
}

/// The open window, to change its settings.
pub fn window_mut(shell: &mut Shell) -> Option<&mut FanoutWindow> {
    state_mut(shell)?.window.as_mut()
}

/// The last Apply's result, while it shows.
pub fn applied(shell: &Shell) -> Option<&Applied> {
    state(shell)?.applied.as_ref()
}

/// The board's undo state: it moves with every edit, undo and redo of `document`.
pub fn revision(shell: &Shell, document: Uuid) -> u64 {
    shell.engine().history().state(Scope::Document(document))
}

/// Opens the window a Command asked for, on the settings the Preferences keep; the Shell
/// calls it after each run.
pub fn after_run(shell: &mut Shell) {
    let Some((document, targets)) = state_mut(shell).and_then(|s| s.opening.take()) else {
        return;
    };
    let mut settings = Settings::from_preferences(&shell.preferences().pcb.fanout);
    // A Via Type this board does not have is the Track Tool's.
    let known = (shell.engine().project())
        .and_then(|p| p.pcb())
        .is_some_and(|pcb| {
            settings
                .via_type
                .is_none_or(|v| pcb.stackup().via_types.iter().any(|t| t.uuid == v))
        });
    if !known {
        settings.via_type = None;
    }
    let typed = format!("{:.2}", settings.distance.unwrap_or(TYPED).0 as f64 / 1e6);
    if let Some(state) = state_mut(shell) {
        state.window = Some(FanoutWindow {
            document,
            targets,
            settings,
            typed,
            changed: f64::NEG_INFINITY,
            preview: None,
            running: None,
            apply_next: false,
            error: None,
        });
    }
}

/// Closes the window; a preview in flight is left to end on its own.
pub fn close(shell: &mut Shell) {
    if let Some(state) = state_mut(shell) {
        state.window = None;
    }
}

/// Keeps the preview up to date at `now` (the window's seconds): takes a finished run,
/// and starts the next once the settings have rested for [`PAUSE`]. Returns how long to
/// wait before looking again, while there is something to wait for.
pub fn poll(shell: &mut Shell, now: f64) -> Option<Duration> {
    let document = window(shell)?.document;
    let revision = revision(shell, document);
    let w = window_mut(shell)?;
    if w.running.as_ref().is_some_and(|r| r.thread.is_finished()) {
        let running = w.running.take()?;
        let took = running.started.elapsed();
        if let Ok(done) = running.thread.join() {
            let outcome = match done.outcome() {
                Ok(value) => {
                    serde_json::from_value::<Planned>(value.clone()).map_err(|e| e.to_string())
                }
                Err(e) => Err(e.message.clone()),
            };
            w.preview = Some(Preview {
                params: running.params,
                revision: running.revision,
                outcome,
                took,
            });
        }
    }
    if w.running.is_some() {
        return Some(Duration::from_millis(30));
    }
    if w.current(revision).is_some() {
        return None;
    }
    let rested = now - w.changed;
    if rested < PAUSE {
        return Some(Duration::from_secs_f64(PAUSE - rested));
    }
    let params = w.params();
    match shell.engine().detach("pcb.fanout.preview", params.clone()) {
        Ok(detached) => {
            let thread = std::thread::Builder::new()
                .name("fanout-preview".into())
                .spawn(move || detached.run(&Signals::default()));
            if let (Ok(thread), Some(w)) = (thread, window_mut(shell)) {
                w.running = Some(Running {
                    params,
                    revision,
                    started: Instant::now(),
                    thread,
                });
            }
            Some(Duration::from_millis(30))
        }
        Err(e) => {
            let w = window_mut(shell)?;
            w.preview = Some(Preview {
                params,
                revision,
                outcome: Err(e.message),
                took: Duration::ZERO,
            });
            None
        }
    }
}

/// Whether Apply is expected to take over [`FanoutState::slow`]: the preview of the same
/// settings did, and the add costs about what the preview costs.
pub fn expected_slow(shell: &Shell) -> bool {
    let (Some(state), Some(w)) = (state(shell), window(shell)) else {
        return false;
    };
    w.preview
        .as_ref()
        .filter(|p| p.params == w.params())
        .is_some_and(|p| p.took > state.slow)
}

/// What Apply does now: `true` when it waits one frame for the wait cursor.
pub fn press_apply(shell: &mut Shell) -> bool {
    if expected_slow(shell) {
        if let Some(w) = window_mut(shell) {
            w.apply_next = true;
        }
        return true;
    }
    apply(shell);
    false
}

/// Runs an Apply held over from the last frame; returns whether one ran.
pub fn apply_held(shell: &mut Shell) -> bool {
    let held = window(shell).is_some_and(|w| w.apply_next);
    if held {
        apply(shell);
    }
    held
}

/// Apply: one `pcb.fanout.add`, the settings kept as Preferences, the window closed and
/// the result shown on the board.
pub fn apply(shell: &mut Shell) {
    let Some(w) = window(shell) else {
        return;
    };
    let (document, params, settings) = (w.document, w.params(), w.settings.clone());
    if let Some(w) = window_mut(shell) {
        w.apply_next = false;
    }
    let out = match shell.run("pcb.fanout.add", params) {
        Ok(out) => out,
        Err(e) => {
            if let Some(w) = window_mut(shell) {
                w.error = Some(e.message);
            }
            return;
        }
    };
    let result = out.get("result").unwrap_or(&out);
    let fanned = result["fanned_out"].as_array().map_or(0, Vec::len);
    let skipped: Vec<Skipped> =
        serde_json::from_value(result["skipped"].clone()).unwrap_or_default();
    let revision = revision(shell, document);
    keep_settings(shell, &settings);
    if let Some(state) = state_mut(shell) {
        state.window = None;
        state.applied = Some(Applied {
            document,
            revision,
            fanned,
            skipped,
        });
    }
}

/// Writes the settings that differ from the `pcb.fanout.*` Preferences.
fn keep_settings(shell: &mut Shell, settings: &Settings) {
    let kept = Settings::from_preferences(&shell.preferences().pcb.fanout).preferences();
    for ((key, value), (_, was)) in settings.preferences().into_iter().zip(kept) {
        if value != was {
            let _ = shell.run_reporting("app.preferences.set", json!({"key": key, "value": value}));
        }
    }
}

/// Drops the result card and the tags.
pub fn dismiss(shell: &mut Shell) {
    if let Some(state) = state_mut(shell) {
        state.applied = None;
    }
}

/// The last result, while the board is as the add left it.
pub fn applied_now(shell: &Shell) -> Option<&Applied> {
    applied(shell).filter(|a| revision(shell, a.document) == a.revision)
}

/// List in Messages: the skipped Pads in the Messages panel, a group per reason.
pub fn list_in_messages(shell: &mut Shell) {
    let Some(applied) = applied(shell).cloned() else {
        return;
    };
    let Some(pcb) = shell.engine().project().and_then(|p| p.pcb()) else {
        return;
    };
    let mut notes = Vec::new();
    for reason in REASONS {
        let pads: Vec<PadRef> = (applied.skipped.iter())
            .filter(|s| s.reason == reason)
            .map(|s| s.pad)
            .collect();
        if pads.is_empty() {
            continue;
        }
        let title = tr!(
            "fanout-messages-group",
            reason = reason_label(reason),
            count = pads.len(),
            note = reason_note(reason)
        );
        for pad in pads {
            let designator = pcb
                .footprint(pad.footprint)
                .map(|f| f.designator.clone())
                .unwrap_or_default();
            let number = pcb
                .footprint_pad(pad)
                .map(|p| p.number.clone())
                .unwrap_or_default();
            notes.push(Note {
                source: SOURCE.to_owned(),
                document: Some(applied.document),
                severity: if by_design(reason) {
                    Severity::Off
                } else {
                    Severity::Warning
                },
                text: tr!(
                    "fanout-messages-line",
                    designator = designator,
                    pad = number,
                    reason = reason_short(reason)
                ),
                group: Some(NoteGroup {
                    title: title.clone(),
                    collapsed: by_design(reason),
                }),
                pad: Some(pad),
            });
        }
    }
    shell.set_notes(SOURCE, notes);
    let _ = shell.run_reporting("panel.show", json!({"panel": "messages"}));
}
