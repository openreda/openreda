//! The Keymap: which key runs which Command or Preset.
//!
//! The default Keymap is a data file, `crates/reda-ui/keymap/reda.toml`, picked by the
//! Preference `keymap.base`. The user's `keymap.toml` (in the config dir) holds only
//! overrides and removals, in the same format (see [`file`]), and applies last.
//!
//! Each binding belongs to a [`Context`]. A key resolves in the most specific one that binds
//! it: the active Tool (or, on a board canvas in 3D, where no Tool runs, the 3D view), then
//! the active Document's type, then global. A key binds once per
//! context; a second binding of it in the same file is a clash, reported as a load error in
//! Messages, and the earlier binding is kept. Text fields and dialogs take keys before the
//! Keymap does (the window checks that before it asks).
//!
//! Bindings are [`Action`]s, the same as bar items, so they resolve, are labelled and
//! greyed out through [`bars::resolve`](crate::bars::resolve) like a menu item, and a menu
//! item shows the shortcut of the binding equal to its own.

mod chord;
mod file;
mod in_3d;
pub mod modifiers;
pub(crate) mod native;

use std::fmt;

use egui::InputState;
use reda_engine::command::{Kind, Registry};
use reda_engine::model::Uuid;
use reda_engine::preferences::KeymapBase;
use serde_json::json;

use crate::bars::{self, Action, Binding, DocumentType};
use crate::shell::Shell;
use crate::tr;
use crate::view3d::ViewMode;

pub use chord::{Chord, KeyName};
pub use in_3d::Press;
pub use modifiers::{Held, ModifierRoles, Role};

/// Where a binding applies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Context {
    Global,
    /// While a Document of this type is the active Document.
    Document(DocumentType),
    /// While a Part's tab is the active Document. A Part has no canvas and no bars of
    /// its own, so it is not a [`DocumentType`].
    Part,
    /// While this Tool is active, such as `tool:wire`.
    Tool(String),
    /// While the active Document is a board shown in 3D (`view3d`), in the Tool's place:
    /// no Tool runs in 3D.
    View3d,
}

impl Context {
    /// Reads `global`, `schematic`, `pcb`, `symbol`, `footprint`, `part` or `tool:<name>`;
    /// `None` for anything else.
    pub fn parse(name: &str) -> Option<Context> {
        Some(match name {
            "global" => Context::Global,
            "schematic" => Context::Document(DocumentType::Schematic),
            "pcb" => Context::Document(DocumentType::Pcb),
            "symbol" => Context::Document(DocumentType::Symbol),
            "footprint" => Context::Document(DocumentType::Footprint),
            "part" => Context::Part,
            "view3d" => Context::View3d,
            other => match other.strip_prefix("tool:") {
                Some(tool) if !tool.is_empty() => Context::Tool(tool.to_owned()),
                _ => return None,
            },
        })
    }
}

impl fmt::Display for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Context::Global => f.write_str("global"),
            Context::Document(DocumentType::Schematic) => f.write_str("schematic"),
            Context::Document(DocumentType::Pcb) => f.write_str("pcb"),
            Context::Document(DocumentType::Symbol) => f.write_str("symbol"),
            Context::Document(DocumentType::Footprint) => f.write_str("footprint"),
            Context::Part => f.write_str("part"),
            Context::Tool(tool) => write!(f, "tool:{tool}"),
            Context::View3d => f.write_str("view3d"),
        }
    }
}

/// What is active now, which picks the contexts a key resolves in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Active {
    /// The active Tool's id ([`Tool::id`](crate::tools::Tool::id); `move` for the context
    /// `tool:move`).
    pub tool: Option<String>,
    /// The active Document's type.
    pub document: Option<DocumentType>,
    /// Whether the active Document is a Part's tab.
    pub part: bool,
    /// Whether the active Document is a board shown in 3D, whose context then stands in
    /// the Tool's.
    pub view3d: bool,
}

/// The Tool whose keys `tool` takes where it binds none itself: the Differential Pair Tool
/// takes every Track Tool key.
pub fn inherits(tool: &str) -> Option<&'static str> {
    match tool {
        "diff_pair" | "multi_track" => Some("route"),
        _ => None,
    }
}

impl Active {
    /// The contexts, most specific first.
    fn contexts(&self) -> impl Iterator<Item = Context> + '_ {
        let tool = if self.view3d {
            Some(Context::View3d)
        } else {
            self.tool.clone().map(Context::Tool)
        };
        // A Tool that takes another's keys resolves in its own context first, then that one.
        let inherited = self
            .tool
            .as_deref()
            .filter(|_| !self.view3d)
            .and_then(inherits)
            .map(|t| Context::Tool(t.to_owned()));
        let document = self.document.map(Context::Document);
        let part = self.part.then_some(Context::Part);
        tool.into_iter()
            .chain(inherited)
            .chain(document)
            .chain(part)
            .chain(std::iter::once(Context::Global))
    }
}

/// The Commands the keys pressed this frame in `ctx`'s window bind, resolved and ready to
/// run; keys whose Command cannot run now are left out, as their greyed menu items. With a
/// dialog open (`dialog` names its undo stack) only global keys apply. A focused Panel
/// keeps the canvas's keys (Del, Mod+C, the Tools') off it, and a focused button or an open
/// menu keeps the plain keys (Space presses it). On a canvas in 3D a Tool key runs `view.2d` before its
/// Tool, and an editing key runs nothing but says in the status bar that editing is in
/// 2D ([`in_3d`]).
pub fn resolve_keys(
    ctx: &egui::Context,
    shell: &mut Shell,
    dialog: Option<reda_engine::model::Scope>,
) -> Vec<(String, serde_json::Value)> {
    let mut active = active(shell);
    // Panels and settings windows take only global keys.
    let panel = matches!(
        shell.layout().focus,
        Some(
            crate::layout::TabKey::Panel(_)
                | crate::layout::TabKey::Settings(_)
                | crate::layout::TabKey::Stackup(_)
        )
    );
    if dialog.is_some() || panel {
        active = Active::default();
    }
    // An open menu has the plain keys too: Escape closes it and leaves the Tool alone.
    let widget_focused = ctx.egui_wants_keyboard_input() || egui::Popup::is_any_open(ctx);
    let registry = shell.engine().registry();
    let edits = |id: &str| registry.get(id).is_some_and(|m| m.kind == Kind::Edit);
    let presses = ctx.input_mut(|i| {
        let wanted = |chord: &Chord| !widget_focused || chord.passes_focused_widgets();
        shell.keymap().take_where(i, &active, wanted, edits)
    });
    let document = shell.active_document().map(|d| d.document);
    let resolve = |action: &Action| bars::resolve_in(shell, action, document, dialog).run.ok();
    let mut out = Vec::new();
    let mut editing = false;
    for press in &presses {
        match press {
            Press::Run(action) => out.extend(resolve(action)),
            Press::Tool(action) => {
                if let Some(tool) = resolve(action) {
                    out.push((ViewMode::TwoD.command().to_owned(), json!({})));
                    out.push(tool);
                }
            }
            Press::Editing => editing = true,
        }
    }
    out.retain(|(id, params)| !crate::view3d::measure::ends_nothing(shell, id, params));
    if editing {
        let note = match shortcut_of(shell, ViewMode::TwoD.command()) {
            Some(key) => tr!("view3d-editing-in-2d", key = key),
            None => tr!("view3d-editing-in-2d-no-key"),
        };
        shell.set_note(note);
    }
    out
}

/// What is active in `shell`: its Tool and its active Document's type.
pub fn active(shell: &Shell) -> Active {
    Active {
        // One Tool is always active (Select at rest); its id names its context. A copper
        // drag in flight has the keys of `tool:drag`.
        tool: Some(if shell.pcb_tool().copper_drag().is_some() {
            "drag".to_owned()
        } else {
            shell.tool().id().to_owned()
        }),
        document: bars::active_type(shell),
        part: shell
            .active_document()
            .is_some_and(|t| crate::element_editor::is_part(shell.engine(), t.document)),
        view3d: shell
            .active_document()
            .is_some_and(|t| t.mode == crate::view3d::ViewMode::ThreeD),
    }
}

/// The shortcut of the Command or Preset `id` (`<command>:<preset>`) in what is active in
/// `shell` now, labelled as on this OS: the Command Palette's lookup.
pub fn shortcut_of(shell: &Shell, id: &str) -> Option<String> {
    shortcut_label(shell, id, cfg!(target_os = "macos"))
}

/// [`shortcut_of`], labelled as on macOS (`mac`) or elsewhere. Widgets pass the OS their
/// egui context reports, as the bars do.
pub fn shortcut_label(shell: &Shell, id: &str, mac: bool) -> Option<String> {
    let binding = if id.contains(':') {
        Binding::Preset(id.to_owned())
    } else {
        Binding::Command(id.to_owned())
    };
    let active = active(shell);
    let keymap = shell.keymap();
    let chord =
        (keymap.shortcut(&binding, &active)).or_else(|| keymap.sole_raw_shortcut(id, &active))?;
    Some(chord.label(mac))
}

/// What is active for the canvas of `document` (or, with `None`, for no Document): the
/// active Tool and that Document's type. An Active Bar shows its own canvas's shortcuts.
pub fn active_for(shell: &Shell, document: Option<Uuid>) -> Active {
    let part = document.is_some_and(|uuid| crate::element_editor::is_part(shell.engine(), uuid));
    let document = document.and_then(|uuid| bars::document_type(shell, uuid));
    Active {
        document,
        part,
        ..active(shell)
    }
}

/// One key bound in one context.
#[derive(Clone, Debug, PartialEq)]
pub struct Bound {
    pub context: Context,
    pub chord: Chord,
    pub action: Action,
    /// The file it came from, as messages name it.
    pub file: &'static str,
}

/// The bindings in force: the base Keymap with the user's file laid over it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Keymap {
    bindings: Vec<Bound>,
    modifiers: ModifierRoles,
}

/// The file name messages give the user's Keymap.
pub const USER_FILE: &str = "keymap.toml";

const REDA: &str = include_str!("../keymap/reda.toml");
const REDA_FILE: &str = "keymap/reda.toml";

impl Keymap {
    /// The `base` Keymap with `user` (the text of `keymap.toml`) applied last. Returns the
    /// problems found, each a message for Messages; bad entries are skipped and a clash
    /// keeps the earlier binding.
    pub fn load(base: KeymapBase, user: Option<&str>) -> (Keymap, Vec<String>) {
        Keymap::load_for(base, user, cfg!(target_os = "macos"))
    }

    /// [`Keymap::load`] as on macOS (`mac`) or elsewhere: `Ctrl` is a key of its own on
    /// macOS only.
    pub fn load_for(base: KeymapBase, user: Option<&str>, mac: bool) -> (Keymap, Vec<String>) {
        let (text, base_file) = match base {
            KeymapBase::Reda => (REDA, REDA_FILE),
        };
        let mut keymap = Keymap::default();
        let (entries, mut problems) = file::parse(base_file, text, mac);
        keymap.apply(base_file, entries, &mut problems);
        if let Some(user) = user {
            let (entries, user_problems) = file::parse(USER_FILE, user, mac);
            problems.extend(user_problems);
            // The user's file replaces base bindings, so clashes are within the file.
            let mut own = Keymap::default();
            own.apply(USER_FILE, entries.clone(), &mut problems);
            for entry in entries {
                match entry {
                    file::Entry::Modifier { role, held } => keymap.modifiers.set(role, held),
                    file::Entry::Unbind { context, chord } => keymap.remove(&context, &chord),
                    file::Entry::Bind { context, chord, .. } => {
                        let Some(bound) = own.find(&context, &chord) else {
                            continue;
                        };
                        // Only the binding the user's file kept.
                        let bound = bound.clone();
                        keymap.remove(&context, &chord);
                        if !keymap.bindings.contains(&bound) {
                            keymap.bindings.push(bound);
                        }
                    }
                }
            }
        }
        (keymap, problems)
    }

    /// Adds `entries` from `file`; a key already bound in the same context is a clash.
    fn apply(&mut self, file: &'static str, entries: Vec<file::Entry>, problems: &mut Vec<String>) {
        for entry in entries {
            match entry {
                file::Entry::Bind {
                    context,
                    chord,
                    action,
                } => {
                    if self.find(&context, &chord).is_some() {
                        problems.push(tr!(
                            "keymap-clash",
                            file = file,
                            key = chord.portable(),
                            context = context.to_string()
                        ));
                        continue;
                    }
                    self.bindings.push(Bound {
                        context,
                        chord,
                        action,
                        file,
                    });
                }
                file::Entry::Modifier { role, held } => self.modifiers.set(role, held),
                file::Entry::Unbind { .. } if file == USER_FILE => {}
                file::Entry::Unbind { chord, .. } => problems.push(tr!(
                    "keymap-base-unbind",
                    file = file,
                    key = chord.portable()
                )),
            }
        }
    }

    fn find(&self, context: &Context, chord: &Chord) -> Option<&Bound> {
        self.bindings
            .iter()
            .find(|b| &b.context == context && &b.chord == chord)
    }

    fn remove(&mut self, context: &Context, chord: &Chord) {
        self.bindings
            .retain(|b| !(&b.context == context && &b.chord == chord));
    }

    /// The held modifier of each mouse gesture role (the `[modifiers]` tables).
    pub fn modifiers(&self) -> &ModifierRoles {
        &self.modifiers
    }

    /// Every binding in force, base bindings first.
    pub fn bindings(&self) -> &[Bound] {
        &self.bindings
    }

    /// Drops the bindings whose Command or Preset `registry` does not have, and returns a
    /// message for each.
    pub fn check(&mut self, registry: &Registry) -> Vec<String> {
        let mut problems = Vec::new();
        self.bindings.retain(|b| {
            let id = match &b.action.binding {
                Binding::Command(id) | Binding::Preset(id) => id.as_str(),
                Binding::Raw { command, .. } => command.as_str(),
            };
            let known = match id.split_once(':') {
                None => registry.get(id).is_some(),
                Some((command, name)) => registry.describe(command).is_some_and(|d| {
                    d["presets"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|p| p["id"] == id || p["id"] == name)
                }),
            };
            if !known {
                problems.push(tr!(
                    "keymap-unknown-command",
                    file = b.file,
                    key = b.chord.portable(),
                    command = id
                ));
            }
            known
        });
        problems
    }

    /// The binding `chord` runs in `active`: the one in the most specific context that
    /// binds it.
    pub fn lookup(&self, chord: &Chord, active: &Active) -> Option<&Action> {
        self.lookup_bound(chord, active).map(|b| &b.action)
    }

    /// [`Keymap::lookup`], with the context the binding is in.
    pub fn lookup_bound(&self, chord: &Chord, active: &Active) -> Option<&Bound> {
        active
            .contexts()
            .find_map(|context| self.find(&context, chord))
    }

    /// The key that runs `binding` in `active`, for menus and tooltips: a key whose
    /// binding a more specific context shadows does not count.
    pub fn shortcut(&self, binding: &Binding, active: &Active) -> Option<&Chord> {
        active.contexts().find_map(|context| {
            self.bindings
                .iter()
                .filter(|b| b.context == context && &b.action.binding == binding)
                .find(|b| {
                    self.lookup(&b.chord, active)
                        .is_some_and(|a| &a.binding == binding)
                })
                .map(|b| &b.chord)
        })
    }

    /// The key that runs Command `id` with params in `active`, when one binding with params
    /// runs it and none without: a key that passes the selection (Smooth Selected Tracks'
    /// `Mod+Alt+G`) is shown where the Command is listed on its own, as in the Palette.
    pub fn sole_raw_shortcut(&self, id: &str, active: &Active) -> Option<&Chord> {
        let mut raw = (self.bindings.iter())
            .map(|b| &b.action.binding)
            .filter(|b| matches!(b, Binding::Raw { command, .. } if command == id));
        let binding = raw.next()?;
        if raw.any(|other| other != binding) {
            return None;
        }
        self.shortcut(binding, active)
    }

    /// Takes the key presses this Keymap binds in `active` out of `input`, and returns
    /// them in the order pressed. Other keys stay for the widgets. On a canvas in 3D a key
    /// the Document's context binds is sorted into Tool, editing and view keys
    /// ([`in_3d`]); `edits` tells an edit Command by its id.
    pub fn take(
        &self,
        input: &mut InputState,
        active: &Active,
        edits: impl Fn(&str) -> bool,
    ) -> Vec<Press> {
        self.take_where(input, active, |_| true, edits)
    }

    /// [`Keymap::take`], for the chords `wanted` accepts only.
    pub fn take_where(
        &self,
        input: &mut InputState,
        active: &Active,
        wanted: impl Fn(&Chord) -> bool,
        edits: impl Fn(&str) -> bool,
    ) -> Vec<Press> {
        let mut presses = Vec::new();
        let mut handled_key: Option<bool> = None;
        input.events.retain(|event| {
            // A native '*' key, or a top-row digit key matched by its place, is followed
            // by its text in the same event batch. A binding consumes both (so the `"` a
            // Danish Shift+2 types does not run a binding on `"` as well); a focused text
            // field keeps it.
            if let Some(handled) = handled_key.take()
                && matches!(event, egui::Event::Text(_))
            {
                return !handled;
            }
            let mut chords = Chord::from_event(event);
            if active.view3d {
                chords = in_3d::chords(chords);
            }
            let wanted: Vec<&Chord> = chords.iter().filter(|chord| wanted(chord)).collect();
            let found = wanted
                .iter()
                .find_map(|chord| self.lookup_bound(chord, active));
            let press = match (active.view3d, wanted.first()) {
                (true, Some(first)) => in_3d::sort(first, found, &edits),
                _ => found.map(|bound| Press::Run(bound.action.clone())),
            };
            if matches!(event, egui::Event::Key { .. })
                && (Chord::on_top_row(event) || chords.iter().any(|c| c.key == KeyName::Char('*')))
            {
                handled_key = Some(press.is_some());
            }
            match press {
                Some(press) => {
                    presses.push(press);
                    false
                }
                None => true,
            }
        });
        presses
    }
}
