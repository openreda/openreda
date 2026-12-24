//! The window: menu bar, the docking layout (Docks, tab groups with the Start page,
//! canvases and Panels), and the status bar with the Panels button. Drawing only; the state
//! lives in [`Shell`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use egui::{Panel, ThemePreference, Ui, UiBuilder};
use reda_engine::Engine;
use reda_engine::model::{Scope, Uuid};
use reda_engine::preferences;
use reda_engine::render::gpu::{GpuContext, Memory};
use serde_json::json;

use crate::agents as bridge_ui;
use crate::bars::draw::{self, Invocation};
use crate::bars::{self, Request};
use crate::bridge::Bridge;
use crate::canvas::{CanvasResources, canvas_id};
use crate::closing::{Closing, Then};
use crate::command_dialog::{self, Call, Dialogs, ParamsDialog};
use crate::dialogs::{FileDialogs, Pick};
use crate::docking::{self, panel_title};
use crate::job_run::JobRuns;
use crate::journal_panel::JournalAction;
use crate::layout::{PanelId, SettingsWindow, TabKey};
use crate::new_project::{FormAction, NewProjectForm};
use crate::os;
use crate::palette::{self, Palette, PaletteOutcome};
use crate::preferences_dialog::{PageId, PreferencesDialog};
use crate::projects_panel::{self, ProjectsAction};
use crate::recovery_dialog::{self, CrashAction, RecoveryAction};
use crate::schematic_dialogs::{self, DialogKind, SchematicDialog};
use crate::settings::FileRequest;
use crate::settings::windows::{Request as SettingsRequest, SettingsWindows};
use crate::shell::{InstalledFonts, Shell};
use crate::start_page::StartAction;
use crate::theme::TokensExt as _;
use crate::user_preferences::Watcher;
use crate::view3d::ViewMode;
use crate::widgets::{self, Tooltip as _};
use crate::writer::{CLOSE_LIMIT, Writer};
use crate::{a11y, crash, keymap, tab_switcher, theme, title_bar, tr};

/// How many targets the Palette remembers as recent.
const RECENT: usize = 8;

/// The REDA window.
pub struct App {
    shell: Shell,
    files: FileDialogs,
    new_project: Option<NewProjectForm>,
    /// The open settings windows.
    settings: SettingsWindows,
    /// A settings window opened again, to raise once its OS window is known.
    raise: Option<SettingsWindow>,
    /// The running Output Job, or the report of the last run.
    jobs: JobRuns,
    saving: crate::view3d::saving::Saving,
    /// The Preferences generation the window last applied (theme, UI scale).
    applied_preferences: Option<u64>,
    /// Wakes the window when `preferences.toml` changes on disk.
    preferences_watcher: Option<Watcher>,
    /// Whether to start the watcher. Off in tests, which poll each frame instead, so a
    /// wake from the thread never adds frames.
    watch_preferences: bool,
    window_title: String,
    /// How the Title bar was set up at the start: **Use the system title bar** applies
    /// on restart.
    title_bar: title_bar::Startup,
    /// The window was built as `title_bar` asks ([`App::with_title_bar`]), so REDA draws
    /// the platform's window chrome. Off for a window made with [`App::new`] alone, such as
    /// a test harness's, which draws the bar as under the system title bar.
    window_chrome: bool,
    /// Whose window chrome REDA draws: this platform's, or another's in a window test
    /// ([`App::with_platform`]).
    platform: title_bar::Platform,
    /// The window's surface is transparent, for the corners REDA rounds itself.
    transparent: bool,
    /// Where the bar was right-clicked this frame, in logical pixels, for the system
    /// window menu.
    window_menu: Option<egui::Pos2>,
    /// The chrome the bar was drawn with this frame and where, for what the platform
    /// places in it itself (macOS's traffic lights).
    drawn_bar: Option<(title_bar::Chrome, egui::Rect)>,
    /// The window's renderer, to free closed canvases' GPU state.
    render_state: Option<egui_wgpu::RenderState>,
    theme_installed: bool,
    /// Whether the OS allowed motion when REDA started: what `general.animate` follows
    /// while it is unset.
    os_allows_motion: bool,
    /// Whether the desktop lets REDA move the system pointer with the arrow keys' Edit
    /// Cursor ([`crate::edit_cursor::desktop_moves_pointer`]).
    desktop_moves_pointer: bool,
    /// A Crash Report from an earlier run, not yet offered.
    crash_report: Option<PathBuf>,
    /// The control port, for agents.
    bridge: Bridge,
    bridge_waker_set: bool,
    /// The open Palette.
    palette: Option<Palette>,
    /// What the Palette chose lately, most recent first, which it shows when empty.
    palette_recent: Vec<palette::Target>,
    /// The hand-written dialogs that replace generated params forms.
    dialogs: Dialogs,
    /// The dialog asking for a Command's missing params.
    params_dialog: Option<Box<dyn ParamsDialog>>,
    /// The shortcut of a Command or Preset id, for the Palette (the Keymap's lookup).
    shortcuts: palette::ShortcutLookup,
    help: crate::help::Dialogs,
    /// The Model Package window.
    model_previews: crate::model_preview::ModelPreviews,
    /// A notice the Shell handed over (Import part's vendor terms), shown until OK.
    notice: Option<String>,
    /// The open schematic dialog (Find, Re-annotate…), if any.
    schematic_dialog: Option<SchematicDialog>,
    /// The closing and quitting prompts.
    closing: Closing,
    /// A relink waiting for the user to confirm taking a file that holds another
    /// Document: the missing Document and the file.
    relink_confirm: Option<(Uuid, PathBuf)>,
}

impl App {
    /// The window on `shell`. REDA's theme is installed on the first frame, as the
    /// Preferences ask.
    pub fn new(shell: Shell) -> App {
        let crash_report = (shell.engine().user_dirs())
            .and_then(|dirs| crash::unseen(&crash::reports_dir(dirs)).pop());
        let title_bar = title_bar::Startup::of(shell.preferences());
        App {
            title_bar,
            window_chrome: false,
            platform: title_bar::Platform::NATIVE,
            transparent: false,
            window_menu: None,
            drawn_bar: None,
            crash_report,
            shell,
            files: FileDialogs::default(),
            new_project: None,
            settings: SettingsWindows::default(),
            raise: None,
            jobs: JobRuns::default(),
            saving: Default::default(),
            applied_preferences: None,
            preferences_watcher: None,
            watch_preferences: false,
            window_title: String::new(),
            render_state: None,
            theme_installed: false,
            os_allows_motion: true,
            desktop_moves_pointer: true,
            help: Default::default(),
            model_previews: Default::default(),
            palette: None,
            palette_recent: Vec::new(),
            dialogs: {
                let mut dialogs = crate::library_dialogs::dialogs();
                schematic_dialogs::register_dialogs(&mut dialogs);
                projects_panel::register_dialogs(&mut dialogs);
                crate::pcb::silkscreen::register_dialogs(&mut dialogs);
                crate::pcb::unused_layers::register(&mut dialogs);
                crate::pcb::dxf_import::register(&mut dialogs);
                crate::pcb::pair_names::register(&mut dialogs);
                crate::pcb::signal_path_add::register(&mut dialogs);
                crate::pcb::paths_between::register(&mut dialogs);
                crate::pcb::path_ends::register(&mut dialogs);
                crate::pcb::dxf_export::register(&mut dialogs);
                crate::pcb::step_export::register(&mut dialogs);
                crate::view3d::save_image::register_dialog(&mut dialogs);
                crate::model_preview::register_dialog(&mut dialogs);
                crate::footprint_editor::model_files::register(&mut dialogs);
                crate::grid::custom_dialog::register(&mut dialogs);
                dialogs
            },
            schematic_dialog: None,
            params_dialog: None,
            shortcuts: Box::new(|_, _| None),
            bridge: Bridge::off(),
            bridge_waker_set: false,
            notice: None,
            closing: Closing::default(),
            relink_confirm: None,
        }
    }

    /// Whether the desktop lets REDA move the system pointer. Without this it does; where
    /// it does not, **Arrow keys move the mouse pointer** shows ticked and disabled, and
    /// the Edit Cursor leaves the pointer behind.
    pub fn with_desktop_moves_pointer(mut self, allows: bool) -> App {
        self.desktop_moves_pointer = allows;
        self
    }

    /// What the OS reduced-motion setting said at launch: `general.animate` follows it
    /// while unset. Without this the chrome animates.
    pub fn with_os_motion(mut self, allows: bool) -> App {
        self.os_allows_motion = allows;
        self
    }

    /// Hosts the control port `bridge` (see [`Bridge::start`]); without one the bridge is
    /// off.
    pub fn with_bridge(mut self, bridge: Bridge) -> App {
        self.bridge = bridge;
        self
    }

    /// Wakes the window when `preferences.toml` changes on disk, so an idle window applies
    /// another instance's change at once. Without it, a change applies on the next frame.
    pub fn watching_preferences(mut self) -> App {
        self.watch_preferences = true;
        self
    }

    pub fn bridge(&self) -> &Bridge {
        &self.bridge
    }

    /// Between frames: runs the bridged Commands waiting, raising the window for a file
    /// another app handed over.
    fn pump_bridge(&mut self, ctx: &egui::Context) {
        if !self.bridge_waker_set {
            let waker = ctx.clone();
            self.bridge.set_waker(move || waker.request_repaint());
            self.bridge_waker_set = true;
        }
        self.bridge.pump(&mut self.shell);
        if self.bridge.take_focus_request() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            self.drop_closed_canvases();
        }
    }

    /// The window as REDA built it at the start, from `startup`
    /// ([`title_bar::Startup::detect`] and [`title_bar::viewport`]): the Title bar gets the
    /// platform's window chrome unless the system title bar is in force: on Wayland the
    /// window controls, dragging, edge resizing and corners, on macOS the traffic lights'
    /// inset and dragging.
    pub fn with_title_bar(mut self, startup: title_bar::Startup) -> App {
        self.title_bar = startup;
        self.window_chrome = true;
        self.platform_changed();
        self
    }

    /// Draws `platform`'s window chrome in place of this platform's, in this window and
    /// its floating windows, with [`App::with_title_bar`]: how the window tests draw
    /// Windows' bar on any platform.
    pub fn with_platform(mut self, platform: title_bar::Platform) -> App {
        self.platform = platform;
        self.platform_changed();
        self
    }

    fn platform_changed(&mut self) {
        let options = (self.platform).viewport(self.title_bar, egui::ViewportBuilder::default());
        self.transparent = self.window_chrome && options.transparent == Some(true);
    }

    /// Lets the window free the GPU state of canvases whose tabs close.
    pub fn with_render_state(mut self, render_state: egui_wgpu::RenderState) -> App {
        self.render_state = Some(render_state);
        self
    }

    /// Shows each Command's shortcut from `lookup` (by Command or Preset id) in the
    /// Command Palette.
    pub fn with_shortcuts(
        mut self,
        lookup: impl Fn(&Shell, &str) -> Option<String> + 'static,
    ) -> App {
        self.shortcuts = Box::new(lookup);
        self
    }

    /// The hand-written dialogs that replace generated params forms; register one with
    /// [`Dialogs::register`].
    pub fn dialogs_mut(&mut self) -> &mut Dialogs {
        &mut self.dialogs
    }

    pub fn shell(&self) -> &Shell {
        &self.shell
    }

    /// The Model Package window, while it is open.
    pub fn model_preview(&self) -> Option<&crate::model_preview::ModelPreview> {
        self.model_previews.preview()
    }

    pub fn shell_mut(&mut self) -> &mut Shell {
        &mut self.shell
    }

    /// How the Title bar was set up when the window started.
    pub fn title_bar_startup(&self) -> title_bar::Startup {
        self.title_bar
    }

    /// The closing and quitting prompts' state.
    pub fn closing(&self) -> &Closing {
        &self.closing
    }

    /// Draws one frame into `ui`, which fills the window.
    pub fn ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if !self.theme_installed {
            theme::fonts::set_source(&ctx, self.shell.font_source());
            theme::motion::system::remember(&ctx, self.os_allows_motion);
            crate::edit_cursor::remember_moves_pointer(&ctx, self.desktop_moves_pointer);
            // The first frame is drawn as the Preferences ask, fonts included.
            theme::set(&ctx, &theme::settings(self.shell.preferences()));
            ctx.set_theme(theme::preference(self.shell.preferences()));
            crate::icons::install_loaders(&ctx);
            // Mod+=, Mod+- and Mod+0 are Keymap bindings that step the UI scale
            // Preference, not egui's own zoom.
            ctx.options_mut(|o| o.zoom_with_keyboard = false);
            if self.window_chrome {
                self.title_bar.remember_decorating(&ctx);
                self.platform.remember(&ctx);
            } else {
                self.title_bar.remember(&ctx);
            }
            self.theme_installed = true;
        }
        self.apply_preferences(&ctx);
        self.pump_bridge(&ctx);
        // After an agent's Commands: a board changed from outside the canvas shows in the
        // route's preview in this frame.
        self.shell.sync_route();
        if self.shell.poll_3d() {
            // A 3D Scene is building: look again until it lands.
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
        self.collect_picked_files();
        self.update_title(&ctx);
        if ctx.input(|i| i.viewport().close_requested())
            && !self.closing.hold_quit(&self.shell, &self.settings)
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        self.keys(&ctx);
        if let Some(text) = self.shell.take_copied_text() {
            ctx.copy_text(text);
        }
        tab_switcher::release(&ctx, &mut self.shell);

        let chrome = if self.window_chrome {
            self.platform.chrome(&ctx, self.title_bar)
        } else {
            title_bar::Chrome::SYSTEM
        };
        let clicked = self.bars(ui, chrome);
        // The status bar's space is set aside before the docking layer's, but what is in
        // it is drawn after, so keyboard focus reaches it last, as it sits in the window.
        let t = ui.tokens();
        let status_height = t.status_bar_height();
        // The status bar is on the base, with no rule above it. Its items bring their own
        // padding; with the card gap beside them their text lines up inside the cards.
        let gap = widgets::CARD_GAP as i8;
        // A window REDA rounds itself shows its bottom corners through the status bar.
        let corner = chrome.corner.round() as u8;
        let frame = egui::Frame::new()
            .fill(t.color.surface.base)
            .corner_radius(egui::CornerRadius {
                sw: corner,
                se: corner,
                ..egui::CornerRadius::ZERO
            })
            .inner_margin(egui::Margin::symmetric(gap, 0));
        let status = Panel::bottom("status-bar")
            .frame(frame)
            .show_separator_line(false)
            .resizable(false)
            .exact_size(status_height)
            .show(ui, |ui| {
                let rect = ui.max_rect();
                ui.advance_cursor_after_rect(rect);
                rect
            })
            .inner;
        let (windows, bridge) = (&mut self.settings, &mut self.bridge);
        let mut settings = |ui: &mut Ui, shell: &mut Shell, window: SettingsWindow| {
            windows.show(ui, shell, bridge, window);
        };
        let frame = docking::show(ui, &mut self.shell, &mut settings);
        let builder = UiBuilder::new()
            .max_rect(status)
            .id_salt("status-bar-content");
        ui.scope_builder(builder, |ui| self.status_bar(ui));
        crate::pcb::layer_hover::finish(&ctx, &mut self.shell);
        tab_switcher::show(&ctx, &mut self.shell);
        title_bar::edge(&ctx, chrome);
        // A menu or toolbar item that lacks params asks for them.
        if let Some((id, params)) = clicked {
            self.call(&id, params);
        }
        for (id, params) in frame.commands {
            self.run_held(&id, params);
        }
        // Keys pressed in a window of its own, unless a dialog here has the keys.
        if !self.dialog_has_keys() {
            for (id, params) in frame.keys {
                if !self.undo_in_settings(&id) {
                    self.run_held(&id, params);
                }
            }
        }
        for (id, params) in frame.calls.into_iter().chain(self.shell.take_calls()) {
            self.call(&id, params);
        }
        if let Some(params) = projects_panel::settle(&ctx, &self.shell) {
            self.run_held("document.rename", params);
        }
        self.handle_requests(&ctx);
        self.help.show(&ctx, self.shell.engine());
        self.model_previews.show(&ctx, &mut self.shell);
        crate::similar::show(&ctx, &mut self.shell);
        crate::pcb::fanout::show(&ctx, &mut self.shell);
        let windows = crate::panels::violation_details::show(&ctx, &self.shell);
        for action in frame.messages.into_iter().chain(windows) {
            if let crate::panels::messages::Action::ShowGroup(group) = action {
                self.open_matched_group(group);
                continue;
            }
            if let Some((window, page)) = crate::panels::messages::apply(&mut self.shell, action) {
                self.open_settings_page(window, &page);
            }
        }
        if let Some(action) = frame.start {
            self.start_action(&ctx, action);
        }
        match frame.projects {
            Some(ProjectsAction::AddLibraryFolder) => {
                self.files.start(&ctx, Pick::LibraryFolder);
            }
            Some(ProjectsAction::ShowInFolder(folder)) => {
                if let Err(e) = os::show_in_folder(&folder) {
                    self.shell
                        .report(tr!("error-show-in-folder", error = e.to_string()));
                }
            }
            Some(ProjectsAction::ProjectSettings) => self.open_project_settings(),
            Some(ProjectsAction::BoardSetup) => self.open_board_setup(),
            Some(ProjectsAction::EditJob(job)) => self.open_output_job(job),
            Some(ProjectsAction::RunJob(job)) => self.jobs.start(&ctx, &mut self.shell, job),
            Some(ProjectsAction::RunAllJobs) => self.jobs.start_all(&ctx, &mut self.shell),
            Some(ProjectsAction::Relink(document)) => {
                let entry = (self.shell.engine().project())
                    .and_then(|p| p.missing_document(document))
                    .cloned();
                if let Some(entry) = entry {
                    let pick = Pick::Relink(document, entry.kind);
                    self.files.start_save(&ctx, pick, entry.title);
                }
            }
            Some(ProjectsAction::Package) => self.call("project.package", json!({})),
            None => {}
        }
        if self.shell.take_raise_main() {
            let root = egui::ViewportId::ROOT;
            ctx.send_viewport_cmd_to(root, egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd_to(root, egui::ViewportCommand::Focus);
        }
        if let Some(window) = self.shell.take_back() {
            self.raise = Some(window);
        }
        self.settings_requests(&ctx);
        if let Some(dialog) = self.settings.dialog_mut(SettingsWindow::OutputJob) {
            self.jobs.run_from_dialog(&ctx, &mut self.shell, dialog);
        }
        self.jobs.show(&ctx, &mut self.shell);
        self.saving.poll(&mut self.shell);
        if let Some(JournalAction::Export) = frame.journal {
            self.files.start(&ctx, Pick::ExportJournal);
        }
        self.drop_closed_canvases();
        bridge_ui::ask(&ctx, &mut self.bridge, &mut self.shell);
        self.shell.save_view_if_due(std::time::Instant::now());
        self.crash_recovery(&ctx);
        self.show_palette(&ctx);
        self.show_params_dialog(&ctx);
        if let Some(answer) = crate::shared_element::show(&ctx, &self.shell)
            && let Err(e) = crate::shared_element::answer(&mut self.shell, answer)
        {
            self.shell.report(tr!("error-command", error = e.message));
        }
        crate::impedance_moved::show(&ctx, &mut self.shell);
        crate::interrupted_save::show(&ctx, &mut self.shell);
        crate::inspection::show(&ctx, &mut self.shell);
        if let Some(path) = crate::upgrade_backups::show(&ctx, &mut self.shell, &mut self.files) {
            // Unsaved edits of the open Project are asked about first.
            self.open_project(&path);
        }
        // The Model it opened is in front of it.
        if self.model_previews.preview().is_none() {
            crate::drafts::show(&ctx, &mut self.shell, &mut self.files);
        }
        crate::format_upgrade::show(&ctx, &mut self.shell, &mut self.files);
        self.show_relink_confirm(&ctx);
        if let Some((id, params)) = crate::pcb::placement_bar::dialogs(&ctx, &mut self.shell) {
            let _ = self.shell.run_reporting(&id, params);
        }
        if let Some((id, params)) = crate::pcb::delete::dialog(&ctx, &self.shell) {
            let _ = self.shell.run_reporting(&id, params);
        }
        crate::pcb::board_shapes::retry_dialog(&ctx, &mut self.shell);
        if let Some((id, params)) = crate::port_partner::menu(&ctx, &mut self.shell) {
            let _ = self.shell.run_reporting(&id, params);
        }
        self.show_notice(&ctx);
        self.show_settings_notice(&ctx);
        if let Some(dialog) = &mut self.schematic_dialog
            && !dialog.show(&ctx, &mut self.shell)
        {
            self.schematic_dialog = None;
        }

        if let Some(form) = &mut self.new_project {
            let palette = (self.shell.palette()).palette(crate::theme::canvas_theme(ctx.theme()));
            match form.show(&ctx, &palette) {
                FormAction::None => {}
                FormAction::Browse => self.files.start(&ctx, Pick::NewProjectLocation),
                FormAction::Cancel => self.new_project = None,
                FormAction::Create => {
                    if let Some(params) = form.params() {
                        if !self
                            .closing
                            .hold(&self.shell, &self.settings, "project.new", &params)
                        {
                            // It is created once the closing prompt is answered.
                            self.new_project = None;
                        } else if self.shell.run_reporting("project.new", params).is_ok() {
                            self.new_project = None;
                            self.drop_closed_canvases();
                        }
                    }
                }
            }
        }
        self.show_closing(&ctx);
        a11y::focus_ring(&ctx);
    }

    /// Runs a Command the GUI asked for, unless it would close a dirty Document's tab or
    /// replace a Project with unsaved changes: then the closing prompt asks first.
    fn run_held(&mut self, id: &str, params: serde_json::Value) {
        // A panel's button for a Command that always asks first, such as Regenerate…,
        // opens its dialog, as does a key whose Command still lacks params (`Mod`+Shift+G
        // asks for a custom grid).
        let registry = self.shell.engine().registry();
        if self.dialogs.asks_always(id)
            || crate::command_dialog::lacks_required(registry, id, &params)
        {
            self.call(id, params);
            return;
        }
        if self.closing.hold(&self.shell, &self.settings, id, &params)
            && crate::shared_element::hold(&mut self.shell, id, &params)
        {
            let _ = self.shell.run_reporting(id, params);
        }
    }

    /// Opens the Project at `path` from the GUI (the Open dialog, a recent Project),
    /// asking first when the open one has unsaved changes.
    pub fn open_project(&mut self, path: &Path) {
        if (self.closing).hold_open(&self.shell, &self.settings, path.to_path_buf()) {
            let _ = self.shell.open_project(path);
            self.drop_closed_canvases();
        }
    }

    /// Asks to close the window, as Quit does: it closes at once when nothing is unsaved,
    /// else once the closing prompt lets it.
    pub fn quit(&mut self, ctx: &egui::Context) {
        if self.closing.hold_quit(&self.shell, &self.settings) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// Draws the closing prompt and carries out its answer.
    fn show_closing(&mut self, ctx: &egui::Context) {
        // A save the prompt asked for may itself wait for an answer, and goes on with it.
        let answered = self.shell.take_format_upgrade_answer();
        let answer = match self.closing.waits_for_upgrade() {
            true if self.shell.format_upgrade().is_some() => return,
            true => match self.closing.upgrade_answered(answered) {
                Some(answer) => answer,
                None => return,
            },
            false => match crate::closing_dialog::show(ctx, &mut self.closing) {
                Some(answer) => answer,
                None => return,
            },
        };
        match (self.closing).answer(&mut self.shell, &mut self.settings, answer) {
            Some(Then::Run(id, params)) => {
                let _ = self.shell.run_reporting(&id, params);
            }
            Some(Then::OpenProject(path)) => {
                let _ = self.shell.open_project(&path);
            }
            Some(Then::Quit) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Some(Then::OpenOutputJob(job)) => {
                self.settings.open_job(&mut self.shell, job);
            }
            None => {}
        }
        self.drop_closed_canvases();
    }

    /// Takes due Recovery Snapshots, and shows the recovery prompt and the Crash Report
    /// offer when there is one.
    fn crash_recovery(&mut self, ctx: &egui::Context) {
        if let Some(wait) = self.shell.tick_recovery(Instant::now()) {
            ctx.request_repaint_after(wait);
        }
        // The background Zone refill, and an own Library collection being checked: keep what they
        // give when they end.
        if self.shell.poll_zone_refill() | self.shell.poll_library_file() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        if let Some(prompt) = self.shell.recovery_prompt() {
            match recovery_dialog::recovery(ctx, prompt) {
                Some(RecoveryAction::Restore(file)) => {
                    let _ = self.shell.restore_snapshot(&file);
                }
                Some(RecoveryAction::Discard(file)) => self.shell.discard_snapshot(&file),
                Some(RecoveryAction::RestoreAll) => self.shell.restore_all(),
                Some(RecoveryAction::DiscardAll) => self.shell.discard_all(),
                Some(RecoveryAction::ShowInFolder(dir)) => self.show_in_folder(&dir),
                None => {}
            }
        } else if let Some(report) = self.crash_report.clone() {
            let dir = report.parent().map(Path::to_path_buf).unwrap_or_default();
            match recovery_dialog::crash(ctx, &report) {
                Some(CrashAction::OpenFolder) => self.show_in_folder(&dir),
                Some(CrashAction::ReportOnGitHub) => {
                    let text = std::fs::read_to_string(&report).unwrap_or_default();
                    ctx.open_url(egui::OpenUrl::new_tab(crash::issue_url(&text)));
                }
                Some(CrashAction::Dismiss) => {
                    crash::mark_seen(&dir);
                    self.crash_report = None;
                }
                None => {}
            }
        }
    }

    fn show_in_folder(&mut self, folder: &Path) {
        if let Err(e) = os::show_in_folder(folder) {
            self.shell
                .report(tr!("error-show-in-folder", error = e.to_string()));
        }
    }

    /// Whether an open dialog takes every key. The Preferences dialog does: its Keyboard
    /// Shortcuts page records them.
    fn dialog_has_keys(&self) -> bool {
        self.closing.ask().is_some()
            || self.new_project.is_some()
            || self.settings.has_keys()
            || self.palette.is_some()
            || self.params_dialog.is_some()
            || self.schematic_dialog.is_some()
            || self.model_previews.preview().is_some()
            || self.shell.unopened().is_some()
            || self.shell.inspection().is_some()
            || self.shell.upgrade_backups().is_some()
            || self.shell.drafts().is_some()
    }

    /// Runs what the Keymap binds to the keys pressed this frame. Text fields and dialogs
    /// take keys first: nothing runs while a text field has the keyboard or the New Project
    /// dialog is open, and while a Project dialog is open (or a Panel or settings window has
    /// the focus) only global keys apply. A focused button keeps the plain keys (Space
    /// presses it), but chords with a modifier and the function keys (F6, Ctrl+Tab) still
    /// apply.
    fn keys(&mut self, ctx: &egui::Context) {
        if ctx.text_edit_focused() || self.dialog_has_keys() {
            return;
        }
        // The Projects panel's dialogs. A settings window picks its stack by its focus.
        let dialog = projects_panel::dialog_open(ctx, &self.shell).then_some(Scope::Project);
        // Escape and Enter go to the tab switcher while it is open.
        tab_switcher::keys(ctx, &mut self.shell);
        for (id, params) in keymap::resolve_keys(ctx, &mut self.shell, dialog) {
            if self.undo_in_settings(&id) {
                continue;
            }
            // Tab and Shift+Tab on the board cycle the selection, not the keyboard focus.
            if id == "selection.cycle" || id == "pcb.selection.widen" {
                ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
            }
            self.run_held(&id, params);
        }
    }

    /// `Mod+Z` inside Board Setup steps back through its pending edits first; true when
    /// it did, so the undo stack is left alone.
    fn undo_in_settings(&mut self, id: &str) -> bool {
        let window = SettingsWindow::BoardSetup;
        if self.blocked_while_shown(id) {
            return true;
        }
        id == "edit.undo"
            && self.shell.layout().focus == Some(TabKey::Settings(window))
            && self.settings.step_back(window)
    }

    /// While the board or a sheet is shown for a settings window the canvas is view-only: keys that edit
    /// or pick a Tool do nothing.
    fn blocked_while_shown(&self, id: &str) -> bool {
        if self.shell.shown_on_board().is_none() {
            return false;
        }
        let edits = (self.shell.engine().registry().get(id))
            .is_some_and(|m| m.kind == reda_engine::command::Kind::Edit);
        edits || id.starts_with("tool.")
    }

    /// The open settings windows.
    pub fn settings_windows(&self) -> &SettingsWindows {
        &self.settings
    }

    /// Shows the settings window `window` once [`SettingsWindows`] opened it: a window
    /// that was open already is raised.
    fn opened(&mut self, was_open: Option<bool>, window: SettingsWindow) {
        if was_open == Some(true) {
            self.raise = Some(window);
        }
    }

    /// Opens the Project Settings window on the open Project, if there is one.
    pub fn open_project_settings(&mut self) {
        let window = SettingsWindow::ProjectSettings;
        let was_open = self.settings.open(&mut self.shell, window);
        self.opened(was_open, window);
    }

    /// Opens a settings window on the page titled `page` (Show rule in Messages).
    pub fn open_settings_page(&mut self, window: SettingsWindow, page: &str) {
        let was_open = self.settings.open(&mut self.shell, window);
        self.opened(was_open, window);
        if let Some(dialog) = self.settings.dialog_mut(window)
            && let Some(i) = dialog.page_titles().iter().position(|t| t == page)
        {
            dialog.select(i);
        }
    }

    /// Opens Board Setup ▸ Matched Groups at `group`: its card open, picked and scrolled
    /// to (a group badge in the Board navigator).
    pub fn open_matched_group(&mut self, group: reda_engine::model::Uuid) {
        use crate::settings::board_setup::MatchedGroupsPage;
        let window = SettingsWindow::BoardSetup;
        let page = crate::tr!("board-setup-page-matched-groups");
        self.open_settings_page(window, &page);
        if let Some(page) = self
            .settings
            .dialog_mut(window)
            .and_then(|d| d.page_mut::<MatchedGroupsPage>())
        {
            page.reveal(group);
        }
    }

    /// Opens the Board Setup window on the open Project's PCB Document, if there is one.
    pub fn open_board_setup(&mut self) {
        let window = SettingsWindow::BoardSetup;
        let was_open = self.settings.open(&mut self.shell, window);
        self.opened(was_open, window);
    }

    /// Opens the Change List window (Update PCB from Schematic) on the open Project; with
    /// no PCB Document, the status bar says why not.
    pub fn open_change_list(&mut self) {
        match self.shell.engine().project() {
            Some(project) if project.pcb().is_some() => {
                let window = SettingsWindow::ChangeList;
                let was_open = self.settings.open(&mut self.shell, window);
                self.opened(was_open, window);
            }
            Some(project) => {
                let why = reda_engine::command::no_pcb(project).to_owned();
                self.shell.report(why);
            }
            None => {}
        }
    }

    /// Opens the Output Job window on `job`, if the open Project has it. Showing another
    /// job asks first when the window has unapplied changes.
    pub fn open_output_job(&mut self, job: reda_engine::model::Uuid) {
        let window = SettingsWindow::OutputJob;
        if self.settings.job().is_some_and(|open| open != job)
            && self.settings.has_unapplied(window)
        {
            self.closing
                .hold_settings(&self.shell, window, Then::OpenOutputJob(job));
            return;
        }
        let was_open = self.settings.open_job(&mut self.shell, job);
        self.opened(was_open, window);
    }

    /// Carries out what the settings windows asked for, closes the state of those whose
    /// tabs closed, and raises one opened again.
    fn settings_requests(&mut self, ctx: &egui::Context) {
        for request in self.settings.take_requests() {
            match request {
                SettingsRequest::Close(window) => self.shell.close_settings(window),
                SettingsRequest::PickFolder(window) => {
                    self.files.start(ctx, Pick::SettingsFolder(window));
                }
                SettingsRequest::PickFile(window, request) => {
                    let extension = match request {
                        FileRequest::ExportChangeList => "changes.html",
                        _ => "redarules",
                    };
                    let name = match request {
                        FileRequest::SaveDefaults => "object-defaults.toml".to_owned(),
                        _ => (self.shell.engine().project())
                            .map(|p| format!("{}.{extension}", p.props().name))
                            .unwrap_or_default(),
                    };
                    self.files
                        .start_save(ctx, Pick::SettingsFile(window, request), name);
                }
                SettingsRequest::OpenStackup(pcb) => {
                    if self
                        .shell
                        .run_reporting("pcb.stackup.open", json!({"document": pcb}))
                        .is_ok()
                    {
                        let viewport = self
                            .shell
                            .layout()
                            .window_of(&TabKey::Stackup(pcb))
                            .map_or(egui::ViewportId::ROOT, docking::viewport_of);
                        ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Minimized(false));
                        ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Focus);
                    }
                }
                SettingsRequest::ShowFolder(folder) => {
                    let _ = std::fs::create_dir_all(&folder);
                    self.show_in_folder(&folder);
                }
                SettingsRequest::EditPreset(preset, page) => {
                    let window = SettingsWindow::ProjectSettings;
                    let was_open = self
                        .settings
                        .open_preset_page(&mut self.shell, preset, page);
                    self.opened(was_open, window);
                }
            }
        }
        let now = ctx.input(|i| i.time);
        self.settings.follow_layout(&self.shell, now);
        if let Some(window) = self.raise.take()
            && let Some(id) = self.shell.layout().window_of(&TabKey::Settings(window))
        {
            let viewport = docking::viewport_of(id);
            ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Focus);
        }
        // A window's place waits a moment before it is written.
        if self.settings.places_pending() {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }

    /// Opens the Preferences window on `page` (where it is, when open; its General page
    /// when it opens with `None`).
    pub fn open_preferences(&mut self, page: Option<PageId>) {
        let was_open = self.settings.open_preferences(&mut self.shell, page);
        self.opened(Some(was_open), SettingsWindow::Preferences);
    }

    pub fn preferences_dialog(&self) -> Option<&PreferencesDialog> {
        self.settings.preferences()
    }

    /// Opens the Palette with `query` typed in.
    fn open_palette(&mut self, query: &str) {
        let shell = &self.shell;
        let shortcut = |id: &str| (self.shortcuts)(shell, id);
        let sources = palette::Sources::of(shell, &shortcut);
        self.palette = Some(Palette::new(sources, self.palette_recent.clone(), query));
    }

    fn show_palette(&mut self, ctx: &egui::Context) {
        let Some(open) = &mut self.palette else {
            return;
        };
        match open.show(ctx) {
            PaletteOutcome::Open => {}
            PaletteOutcome::Close => self.palette = None,
            PaletteOutcome::Choose(target) => {
                self.palette = None;
                self.palette_recent.retain(|t| *t != target);
                self.palette_recent.insert(0, target.clone());
                self.palette_recent.truncate(RECENT);
                match &target {
                    palette::Target::Run(id) => match palette::menu_call(&self.shell, id) {
                        Some(Ok((command, params))) => self.call(&command, params),
                        Some(Err(why)) => self.shell.report(why),
                        None => self.call(id, json!({})),
                    },
                    _ => palette::go_to(&mut self.shell, &target),
                }
                self.handle_requests(ctx);
            }
        }
    }

    /// Notices another instance's change to `preferences.toml`, and applies the theme,
    /// Density, text size, fonts and UI scale whenever the Preferences change. The tokens
    /// belong to the egui context, so every window follows on its next frame.
    fn apply_preferences(&mut self, ctx: &egui::Context) {
        if self.watch_preferences
            && self.preferences_watcher.is_none()
            && let Some(dirs) = self.shell.engine().user_dirs()
        {
            let waker = ctx.clone();
            self.preferences_watcher = Some(Watcher::start(dirs.preferences_file(), move || {
                waker.request_repaint()
            }));
        }
        // The Watcher looks at the file, off this thread; without one, each frame does.
        if (self.preferences_watcher.as_ref()).is_none_or(Watcher::take_changed) {
            self.shell.poll_preferences();
        }
        let generation = self.shell.preferences_generation();
        if self.applied_preferences == Some(generation) {
            return;
        }
        let prefs = self.shell.preferences();
        ctx.set_theme(theme::preference(prefs));
        theme::set(ctx, &theme::settings(prefs));
        let scale = prefs.general.ui_scale as f32;
        if (ctx.zoom_factor() - scale).abs() > f32::EPSILON {
            ctx.set_zoom_factor(scale);
        }
        self.applied_preferences = Some(generation);
    }

    /// Calls a Command from the GUI: it runs when its params are complete, else its
    /// params dialog opens.
    fn call(&mut self, id: &str, params: serde_json::Value) {
        if !self.closing.hold(&self.shell, &self.settings, id, &params) {
            return;
        }
        if !crate::shared_element::hold(&mut self.shell, id, &params) {
            return;
        }
        if let Call::Dialog(dialog) = self.dialogs.call(&mut self.shell, id, params) {
            self.params_dialog = Some(dialog);
        }
    }

    /// Opens the DXF import dialog on the file at `path`, as picking it from File ▸
    /// Import DXF… does.
    pub fn open_dxf_import(&mut self, path: &Path) {
        let dialog = crate::pcb::dxf_import::DxfImportDialog::on_file(&mut self.shell, path);
        self.params_dialog = Some(Box::new(dialog));
    }

    /// Opens the DXF export dialog with where to save already chosen, as the save picker
    /// leaves it: Export then runs `pcb.export_dxf` at once.
    pub fn open_dxf_export(&mut self, path: &Path) {
        let dialog = crate::pcb::dxf_export::DxfExportDialog::saving_to(&self.shell, path);
        self.params_dialog = Some(Box::new(dialog));
    }

    /// Opens the STEP export dialog with where to save already chosen, as the save picker
    /// leaves it: Export then runs `pcb.export_step` at once.
    pub fn open_step_export(&mut self, path: &Path) {
        let dialog = crate::pcb::step_export::StepExportDialog::saving_to(&self.shell, path);
        self.params_dialog = Some(Box::new(dialog));
    }

    /// Opens Save image… for board `document` with `path` already chosen, so Save writes
    /// there at once (tests).
    pub fn open_save_image(&mut self, document: Uuid, path: &Path) {
        let dialog =
            crate::view3d::save_image::SaveImageDialog::saving_to(&self.shell, document, path);
        self.params_dialog = Some(Box::new(dialog));
    }

    /// Whether Save image… is still drawing an image.
    pub fn saving_image(&self) -> bool {
        self.saving.busy()
    }

    /// The open params dialog, for tests that look inside.
    pub fn params_dialog(&self) -> Option<&dyn ParamsDialog> {
        self.params_dialog.as_deref()
    }

    /// Relinks the missing `document` to the file at `path`, as picked in the file
    /// dialog. A file that holds another Document asks first.
    pub fn relink(&mut self, document: Uuid, path: &Path) {
        let params = json!({ "document": document, "path": path });
        match self.shell.run("document.relink", params) {
            Err(e) if e.details.as_ref().is_some_and(|d| d["confirm"] == true) => {
                self.relink_confirm = Some((document, path.to_path_buf()));
            }
            Err(e) => self.shell.report(tr!("error-command", error = e.message)),
            Ok(_) => self.shell.dismiss_message(),
        }
    }

    /// Asks whether to relink to a file that holds another Document.
    fn show_relink_confirm(&mut self, ctx: &egui::Context) {
        let Some((document, path)) = self.relink_confirm.clone() else {
            return;
        };
        let name = (self.shell.engine().project())
            .and_then(|p| p.missing_document(document))
            .map(|e| e.title.clone());
        let Some(name) = name else {
            self.relink_confirm = None;
            return;
        };
        let file = reda_engine::fs::display_path(&path);
        let (mut relink, mut close) = (false, false);
        let modal = crate::modal::Dialog::new(
            egui::Id::NULL.with("relink-confirm"),
            tr!("relink-confirm-title"),
        )
        .width(380.0)
        .show(ctx, |ui| {
            ui.label(tr!(
                "relink-confirm",
                file = file.as_str(),
                name = name.as_str()
            ));
            crate::modal::buttons(ui, |ui| {
                relink = ui
                    .add(widgets::button(tr!("relink-anyway")).primary())
                    .clicked();
                close = ui.add(widgets::button(tr!("dialog-cancel"))).clicked();
            });
        });
        if relink {
            let params = json!({ "document": document, "path": path, "confirm": true });
            let _ = self.shell.run_reporting("document.relink", params);
        }
        if relink || close || modal.should_close() {
            self.relink_confirm = None;
        }
    }

    fn show_params_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.params_dialog else {
            return;
        };
        match dialog.show(ctx, &mut self.shell) {
            command_dialog::Outcome::Open => {}
            command_dialog::Outcome::Cancel => self.params_dialog = None,
            command_dialog::Outcome::Run(params) => {
                let id = dialog.command().to_owned();
                if !self.closing.hold(&self.shell, &self.settings, &id, &params) {
                    // It runs once the closing prompt is answered.
                    self.params_dialog = None;
                    return;
                }
                if !crate::shared_element::hold(&mut self.shell, &id, &params) {
                    // It runs once the shared-element question is answered.
                    self.params_dialog = None;
                    return;
                }
                if id == crate::view3d::save_image::COMMAND {
                    let wake = ctx.clone();
                    let wake = move || wake.request_repaint();
                    match self.saving.start(&mut self.shell, params, wake) {
                        Ok(()) => self.params_dialog = None,
                        Err(e) => dialog.failed(&e),
                    }
                    return;
                }
                match self.shell.run_reporting(&id, params) {
                    Ok(out) => {
                        if let Some((next, params)) = dialog.then(&out) {
                            // Errors reach the status bar; the first Command's work stays.
                            let _ = self.shell.run_reporting(&next, params);
                        }
                        self.params_dialog = None;
                        self.handle_requests(ctx);
                    }
                    Err(e) => dialog.failed(&e),
                }
            }
        }
    }

    /// Shows the notice the Shell has, such as the first Import part's vendor-terms
    /// notice, until OK.
    fn show_notice(&mut self, ctx: &egui::Context) {
        if self.notice.is_none() {
            self.notice = self.shell.take_notice();
        }
        let Some(notice) = &self.notice else {
            return;
        };
        let mut close = false;
        let modal =
            crate::modal::Dialog::new(egui::Id::NULL.with("notice"), tr!("import-notice-title"))
                .width(420.0)
                .show(ctx, |ui| {
                    ui.label(notice);
                    crate::modal::buttons(ui, |ui| {
                        close = ui.add(widgets::button(tr!("notice-ok"))).clicked();
                    });
                });
        if close || modal.should_close() {
            self.notice = None;
        }
    }

    /// Shows what of an earlier REDA's settings was reset, until OK.
    fn show_settings_notice(&mut self, ctx: &egui::Context) {
        if self.shell.settings_notice.is_empty() {
            return;
        }
        let mut close = false;
        let id = egui::Id::NULL.with("settings_notice");
        let modal = crate::modal::Dialog::new(id, tr!("settings-notice-title"))
            .width(560.0)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(320.0)
                    .show(ui, |ui| {
                        for line in &self.shell.settings_notice {
                            ui.label(line);
                        }
                    });
                crate::modal::buttons(ui, |ui| {
                    close = ui.add(widgets::button(tr!("notice-ok"))).clicked();
                });
            });
        if close || modal.should_close() {
            self.shell.settings_notice.clear();
        }
    }

    fn open_new_project(&mut self) {
        let (presets, default) = self.shell.fab_preset_choices();
        let index = self.shell.library_index();
        self.new_project = Some(NewProjectForm::new(presets, default, index));
    }

    fn collect_picked_files(&mut self) {
        match self.files.poll() {
            Some((Pick::OpenProject, path)) => self.open_project(&path),
            Some((Pick::Inspect, path)) => self.shell.inspect(Some(path)),
            Some((pick @ (Pick::BackupRestore | Pick::BackupExport), path)) => {
                crate::upgrade_backups::picked(&mut self.shell, pick, &path);
            }
            Some((pick @ (Pick::DraftPhoto | Pick::GeneratorScript | Pick::DraftExport), path)) => {
                crate::drafts::picked(&mut self.shell, pick, &path);
            }
            Some((Pick::ExportJournal, path)) => {
                let _ = self.shell.export_journal(&path);
            }
            Some((Pick::ExportPdf, path)) => {
                let _ = schematic_dialogs::export_pdf(&mut self.shell, &path);
            }
            Some((Pick::NewProjectLocation, path)) => {
                if let Some(form) = &mut self.new_project {
                    form.location = path.display().to_string();
                }
            }
            Some((Pick::UpgradeBackups, path)) => {
                if let Some(ask) = self.shell.format_upgrade_mut() {
                    ask.backup_root = path.display().to_string();
                }
            }
            Some((Pick::UpgradeDestination, path)) => {
                if let Some(ask) = self.shell.format_upgrade_mut() {
                    ask.destination = Some(path.display().to_string());
                }
            }
            Some((Pick::LibraryFolder, path)) => {
                if let Some(folder) = self.shell.engine().location() {
                    let relative = os::relative_path(folder, &path);
                    let path = relative.to_string_lossy().replace('\\', "/");
                    let _ = self
                        .shell
                        .run_reporting("project.library.add", json!({ "path": path }));
                }
            }
            Some((Pick::SettingsFolder(window), path)) => {
                self.settings.picked_folder(&mut self.shell, window, &path);
            }
            Some((Pick::SettingsFile(window, request), path)) => {
                (self.settings).picked_file(&mut self.shell, window, request, &path);
            }
            Some((Pick::Relink(document, _), path)) => self.relink(document, &path),
            // The Import part and DXF import dialogs run their own pickers.
            Some((
                Pick::ImportSymbol
                | Pick::ImportFolder
                | Pick::ImportFootprint
                | Pick::ImportModel
                | Pick::ImportDxf
                | Pick::ExportDxf
                | Pick::ExportStep
                | Pick::SaveImage
                | Pick::AttachModel
                | Pick::ModelPackage
                | Pick::SaveModel,
                _,
            ))
            | None => {}
        }
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let title = match self.shell.engine().project() {
            Some(p) => tr!("window-title-project", project = p.props().name.as_str()),
            None => tr!("window-title"),
        };
        if title != self.window_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.window_title = title;
        }
    }

    /// The Title bar for the active Document's type, drawn from the bar data files.
    /// Returns the item clicked, if any.
    fn bars(&mut self, ui: &mut Ui, chrome: title_bar::Chrome) -> Option<Invocation> {
        let bars = bars::for_document(bars::active_type(&self.shell));
        let scale = preferences::nearest_ui_scale(f64::from(ui.ctx().zoom_factor()));
        let mut checked = BTreeMap::from([
            ("view.theme.set", json!({ "theme": theme_value(ui.ctx()) })),
            ("view.ui_scale.set", json!({ "scale": scale })),
        ]);
        // The cross-probe switches show checked while on.
        let probe = self.shell.cross_probe_switches();
        if probe.selection {
            checked.insert("view.cross_select.toggle", json!({}));
        }
        if probe.nets {
            checked.insert("view.net_cross_probe.toggle", json!({}));
        }
        if let Some(document) = self.shell.active_document().map(|d| d.document) {
            let grid = self.shell.grid(document);
            let mut params = json!({ "document": document.to_string(), "grid": grid.x.0 });
            if let Some(y) = grid.y_if_not_square() {
                params["grid_y"] = json!(y.0);
            }
            checked.insert("view.grid.set", params);
        }
        let cx = draw::Cx {
            shell: &self.shell,
            checked: &checked,
            document: self.shell.active_document().map(|d| d.document),
        };
        let outcome = title_bar::show(ui, &cx, bars, chrome);
        let ctx = ui.ctx();
        let menu = title_bar::drive(ctx, chrome, outcome.window, &outcome.background);
        self.window_menu = menu.map(|p| (p.to_vec2() * ctx.zoom_factor()).to_pos2());
        self.drawn_bar = Some((chrome, outcome.background.rect));
        outcome.run
    }

    /// Carries out what the view Commands asked of the window.
    fn handle_requests(&mut self, ctx: &egui::Context) {
        let requests = bars::take_requests(self.shell.engine());
        if !requests.is_empty() {
            // This frame is drawn already, and one an agent asked for moves no pointer.
            ctx.request_repaint();
        }
        for request in requests {
            match request {
                Request::NewProject => self.open_new_project(),
                Request::Palette => self.open_palette(""),
                Request::CommandPalette => self.open_palette(">"),
                Request::OpenProject => self.files.start(ctx, Pick::OpenProject),
                Request::Quit => self.quit(ctx),
                Request::ZoomFit(document) => {
                    if let Some(tab) = self.shell.document_tab_mut(document) {
                        tab.remember_view();
                        tab.camera = None;
                    }
                }
                Request::Recenter(document) => self.shell.recenter(document),
                Request::PreviousView(document) => {
                    self.shell.previous_view(document);
                }
                Request::ZoomSelection(document) => {
                    self.shell.zoom_to_selection(document);
                }
                Request::ZoomTo(document, objects) => {
                    self.shell.zoom_to_objects(document, &objects);
                }
                Request::ZoomClose(document, objects, closeness) => {
                    self.shell.zoom_closely(document, &objects, closeness);
                }
                Request::JumpTo(document, jump) => self.shell.jump(document, jump),
                Request::Preferences => self.open_preferences(None),
                Request::Theme(choice) => ctx.set_theme(match choice {
                    preferences::Theme::FollowOs => ThemePreference::System,
                    preferences::Theme::Dark => ThemePreference::Dark,
                    preferences::Theme::Light => ThemePreference::Light,
                }),
                Request::UiScale(scale) => ctx.set_zoom_factor(scale as f32),
                Request::About => self.help.open_about(),
                Request::ModelPackage(what) => {
                    let libraries = self.shell.engine().library_folders();
                    let proofs = self.shell.engine().mesh_cache().proofs().clone();
                    self.model_previews.open(ctx, *what, libraries, proofs);
                }
                Request::Inspect(None) if self.shell.engine().project().is_none() => {
                    self.files.start(ctx, Pick::Inspect);
                }
                Request::Inspect(path) => self.shell.inspect(path),
                Request::Drafts(draft) => self.shell.open_drafts(draft),
                Request::UpgradeBackups => self.shell.open_upgrade_backups(),
                Request::Schematic(DialogKind::ExportPdf) => {
                    let name = schematic_dialogs::pdf_file_name(&self.shell);
                    self.files.start_save(ctx, Pick::ExportPdf, name);
                }
                Request::Schematic(kind) => {
                    self.schematic_dialog = SchematicDialog::open(kind, &mut self.shell);
                }
                Request::Library(dialog) => {
                    self.schematic_dialog = dialog.open(&mut self.shell);
                }
                Request::ChangeList => self.open_change_list(),
                Request::ProjectSettings => self.open_project_settings(),
                Request::BoardSetup => self.open_board_setup(),
                Request::KeyboardShortcuts => {
                    self.open_preferences(Some(PageId::KEYBOARD_SHORTCUTS))
                }
                Request::View3dPreferences => self.open_preferences(Some(PageId::VIEW_3D)),
                Request::ViewMode(document, mode) => self.shell.set_view_mode(document, mode),
                Request::View3d(document, ask) => self.shell.ask_3d(document, ask),
            }
        }
    }

    /// Draws the status bar. From the left: the active
    /// Document's segments ([`crate::status_bar`]), the notes, then at the right the
    /// out-of-sync badge, the bridge indicator and the Panels button.
    fn status_bar(&mut self, ui: &mut Ui) {
        let mut clicked = Vec::new();
        let t = ui.tokens();
        widgets::status_bar(ui, |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.panels_button(ui);
                if bridge_ui::indicator(ui, &mut self.bridge, &mut self.shell) {
                    self.open_preferences(Some(PageId::AGENTS));
                }
                let pending = self.shell.out_of_sync();
                if pending > 0 {
                    let badge = widgets::status_item(tr!("status-out-of-sync", count = pending))
                        .tone(widgets::Status::Warning);
                    if ui
                        .add(badge)
                        .tooltip(tr!("status-out-of-sync-hint"))
                        .clicked()
                    {
                        self.open_change_list();
                    }
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    clicked = crate::status_bar::show(ui, &self.shell);
                    let first = self.shell.active_document().is_none();
                    if self.shell.zones_need_refill() {
                        ui.add_space(widgets::STATUS_ITEM_PAD);
                        let note = t.ty.small.rich(tr!("status-zones-stale"));
                        ui.label(note.color(t.color.warning.text));
                        if ui
                            .add(widgets::status_item(tr!("status-zones-refill")))
                            .clicked()
                        {
                            let _ = self.shell.run_reporting("pcb.zone.fill", json!({}));
                        }
                    }
                    self.status_message(ui, first);
                });
            });
        });
        for out in clicked {
            match out {
                crate::status_bar::Out::Run(id, params) => {
                    let _ = self.shell.run_reporting(&id, params);
                }
                crate::status_bar::Out::Call(id, params) => self.call(&id, params),
            }
        }
    }

    /// The status bar's error or note with its Dismiss button, or "Ready" when the bar
    /// shows nothing else (`idle`).
    fn status_message(&mut self, ui: &mut Ui, idle: bool) {
        let t = ui.tokens();
        match (self.shell.message(), self.shell.note()) {
            (Some(message), _) => {
                let message = t.ty.small.rich(message).color(t.color.error.text);
                status_text(ui, message);
                if ui
                    .add(widgets::status_item(tr!("status-dismiss")))
                    .clicked()
                {
                    self.shell.dismiss_message();
                }
            }
            (None, Some(note)) => {
                let note = t.ty.small.rich(note).color(t.color.text.muted);
                status_text(ui, note);
                if ui
                    .add(widgets::status_item(tr!("status-dismiss")))
                    .clicked()
                {
                    self.shell.dismiss_note();
                }
            }
            (None, None) => {
                if idle {
                    let ready = t.ty.small.rich(tr!("status-ready"));
                    ui.add_space(widgets::STATUS_ITEM_PAD);
                    ui.label(ready.color(t.color.text.muted));
                }
            }
        }
    }

    /// The Panels button: shows any Panel, reopening a closed one in its usual Dock.
    fn panels_button(&mut self, ui: &mut Ui) {
        let button = ui.add(widgets::status_item(tr!("status-panels")));
        widgets::menu(&button).show(|ui| {
            let closed = self.shell.layout().closed_panels();
            for panel in PanelId::ALL {
                let title = panel_title(panel);
                let label = if closed.contains(&panel) {
                    tr!("panels-reopen", panel = title.as_str())
                } else {
                    title
                };
                if ui.add(widgets::menu_item(label)).clicked() {
                    let _ = self
                        .shell
                        .run_reporting(&format!("panel.show:{}", panel.id()), json!({}));
                    ui.close();
                }
            }
        });
    }

    fn start_action(&mut self, ctx: &egui::Context, action: StartAction) {
        match action {
            StartAction::NewProject => self.open_new_project(),
            StartAction::OpenProject => self.files.start(ctx, Pick::OpenProject),
            StartAction::OpenRecent(path) => self.open_project(&path),
            StartAction::RemoveRecent(path) => self.shell.remove_recent(&path),
        }
    }

    /// Frees the GPU state of canvases whose tabs closed, and says which boards are on
    /// screen in 3D, whose memory is the last to be given up.
    fn drop_closed_canvases(&self) {
        let Some(render_state) = &self.render_state else {
            return;
        };
        let tabs = self.shell.document_tabs().iter().map(canvas_id);
        let keep: Vec<egui::Id> = tabs.chain(self.model_previews.canvas()).collect();
        if let Some(res) = render_state
            .renderer
            .write()
            .callback_resources
            .get_mut::<CanvasResources>()
        {
            res.retain(&keep);
            let layout = self.shell.layout();
            let shown = (self.shell.document_tabs().iter())
                .filter(|t| t.mode == ViewMode::ThreeD || t.view3d.is_some())
                .filter(|t| layout.is_shown(&t.tab));
            let shown = shown.map(canvas_id).chain(self.model_previews.canvas());
            res.note_shown(shown.collect());
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        App::ui(self, ui);
        if let Some((chrome, bar)) = self.drawn_bar.take() {
            title_bar::place_native_controls(frame, ui.ctx(), chrome, bar);
        }
        if let Some(at) = self.window_menu.take() {
            title_bar::show_window_menu(frame, at);
        }
    }

    /// A transparent window shows nothing where REDA paints nothing: its round corners.
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        if self.transparent {
            return [0.0; 4];
        }
        visuals.panel_fill.to_normalized_gamma_f32()
    }

    /// The window closes: the view state is saved, and the open Project's Recovery
    /// Snapshots go only when the close got past the closing prompt (or nothing was
    /// unsaved). A close that skipped the prompt keeps them for the next start to offer.
    ///
    /// Nothing waits here, so the window goes at once however slow the disk is: [`run`]
    /// waits for the [`writer`](Shell::writer) once it is gone.
    fn on_exit(&mut self) {
        self.shell.save_view();
        if self.closing.may_clear_snapshots(&self.shell) {
            self.shell.close_cleanly();
        }
    }
}

/// The `general.theme` value of the theme the window shows.
fn theme_value(ctx: &egui::Context) -> &'static str {
    match ctx.options(|o| o.theme_preference) {
        ThemePreference::System => "follow_os",
        ThemePreference::Dark => "dark",
        ThemePreference::Light => "light",
    }
}

/// The window's GPU setup: egui's own, with what the 3D view's qualities need of the device
/// where the GPU has it.
fn wgpu_options() -> egui_wgpu::WgpuConfiguration {
    let mut options = egui_wgpu::WgpuConfiguration::default();
    if let egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_setup {
        let usual = setup.device_descriptor.clone();
        setup.device_descriptor = Arc::new(move |adapter| {
            let mut device = usual(adapter);
            device.required_features |= reda_engine::render::gpu::wanted_features(adapter);
            device
        });
    }
    options
}

/// Makes the canvas pipelines for a window drawn with `render_state`. The window (or a
/// test harness) must call this once before the first canvas paints.
pub fn install_canvas(render_state: &egui_wgpu::RenderState, sample_count: u32) {
    let context = GpuContext::new(
        &render_state.adapter,
        render_state.device.clone(),
        render_state.queue.clone(),
        Memory::process(),
    );
    context.memory().note_window(&context);
    let resources = CanvasResources::new(context, render_state.target_format, sample_count);
    render_state
        .renderer
        .write()
        .callback_resources
        .insert(resources);
}

/// Draws every 3D view at rest in one go from now on, in place of piece by piece, for a test
/// that takes one picture of the window. Call it after [`install_canvas`].
pub fn draw_views_whole(render_state: &egui_wgpu::RenderState) {
    let mut renderer = render_state.renderer.write();
    if let Some(canvas) = (renderer.callback_resources).get_mut::<CanvasResources>() {
        canvas.draw_whole();
    }
}

/// Opens the REDA window on `engine` and runs until it closes. `fonts` supplies installed
/// fonts on demand; `open` is a Project to open at once. Without one, the last Project
/// reopens when the Preferences ask for it.
pub fn run(
    engine: Engine,
    fonts: Arc<dyn InstalledFonts>,
    open: Option<PathBuf>,
) -> eframe::Result {
    // Read before the window is created: the system title bar Preference applies on
    // restart, and a desktop that decorates every window forces it.
    let startup = title_bar::Startup::detect(&preferences::current(engine.user_dirs()));
    let viewport = egui::ViewportBuilder::default()
        .with_title(tr!("window-title"))
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([480.0, 320.0]);
    // Read at each launch, and not followed while REDA runs.
    let os_motion = theme::motion::system::AtLaunch::start();
    let options = eframe::NativeOptions {
        viewport: title_bar::viewport(startup, viewport),
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: wgpu_options(),
        ..Default::default()
    };
    // Kept past the window, to wait for its writes.
    let writer = Arc::new(std::sync::OnceLock::<Writer>::new());
    let windows = writer.clone();
    let ran = crate::keymap::native::run(
        "REDA",
        options,
        Box::new(move |cc| {
            let render_state = cc
                .wgpu_render_state
                .as_ref()
                .ok_or("REDA draws with wgpu, but the window has no wgpu renderer")?;
            install_canvas(render_state, 1);
            let mut shell = Shell::new(engine).with_fonts(fonts);
            let _ = windows.set(shell.writer().clone());
            match open {
                Some(path) => {
                    let _ = shell.open_project(&path);
                }
                None => shell.reopen_last_project(),
            }
            // After the Shell, so the catalogue agents see has the app's own Commands.
            let bridge = Bridge::start(&shell);
            Ok(Box::new(
                App::new(shell)
                    .with_title_bar(startup)
                    .with_os_motion(os_motion.allows_motion(theme::motion::system::LAUNCH_WAIT))
                    .with_desktop_moves_pointer(crate::edit_cursor::desktop_moves_pointer())
                    .with_render_state(render_state.clone())
                    .with_bridge(bridge)
                    .watching_preferences()
                    .with_shortcuts(keymap::shortcut_of),
            ))
        }),
    );
    if let Some(writer) = writer.get()
        && !writer.wait(CLOSE_LIMIT)
    {
        // Ends the process without the writer's own wait: the disk had its time.
        eprintln!("reda-app: the disk did not answer, so the last view state may be lost");
        std::process::exit(1);
    }
    ran
}

/// The room a message leaves for its Dismiss button in the status bar, in points.
const DISMISS_WIDTH: f32 = 80.0;

/// A message in the status bar, cut short where the bar is full: hovering shows all of it.
fn status_text(ui: &mut Ui, text: egui::RichText) {
    ui.add_space(widgets::STATUS_ITEM_PAD);
    let dismiss = ui.tokens().size.of(DISMISS_WIDTH);
    ui.scope(|ui| {
        ui.set_max_width((ui.available_width() - dismiss).max(0.0));
        ui.add(egui::Label::new(text).truncate());
    });
}
