//! Native file pickers, run off the UI thread.

use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::task::{Context, Poll, Wake, Waker};

use reda_engine::collection::COLLECTION_EXTENSION;
use reda_engine::format::FileKind;
use reda_engine::model::{DocumentKind, Uuid};

use crate::layout::SettingsWindow;
use crate::settings::FileRequest;
use crate::tr;

/// What a pending file picker is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    /// A `.reda` file to open.
    OpenProject,
    /// The folder a new Project is created in.
    NewProjectLocation,
    /// A folder to add as a Project Library.
    LibraryFolder,
    /// A folder a settings window's page asked for (a user Library folder, for
    /// Preferences).
    SettingsFolder(SettingsWindow),
    /// A file a settings window's page asked for.
    SettingsFile(SettingsWindow, FileRequest),
    /// Where to save the exported Journal.
    ExportJournal,
    /// The symbol file Import part reads, or an EasyEDA part file alone.
    ImportSymbol,
    /// The vendor download folder Import part reads, in place of a part file.
    ImportFolder,
    /// The footprint file Import part reads.
    ImportFootprint,
    /// The STEP file Import part places an EasyEDA part's 3D model with.
    ImportModel,
    /// Where to write the schematic PDF.
    ExportPdf,
    /// The DXF drawing to import onto the board.
    ImportDxf,
    /// Where to write the board's DXF.
    ExportDxf,
    /// Where to write the board's STEP.
    ExportStep,
    /// Where Save image… writes what the 3D view shows.
    SaveImage,
    /// The file a missing Document of this kind is relinked to.
    Relink(Uuid, DocumentKind),
    /// The STEP file Add Model Body… or Replace Model… attaches.
    AttachModel,
    /// The folder of one of REDA's own Models to preview.
    ModelPackage,
    /// Where a Project's original files are copied before its format changes.
    UpgradeBackups,
    /// The new folder for a copy of a Project in the new format.
    UpgradeDestination,
    /// The file whose design is looked at without opening it.
    Inspect,
    /// The new folder an upgrade backup is restored to.
    BackupRestore,
    /// The new folder an upgrade backup is copied to.
    BackupExport,
    /// The photo to lay over a Part draft's Model.
    DraftPhoto,
    /// The script of a generator to register.
    GeneratorScript,
    /// Where a Part draft's definition is written.
    DraftExport,
    /// Where Save Model As… writes a Model Body's Model.
    SaveModel,
}

thread_local! {
    /// What the next pickers opened on this thread answer, instead of showing.
    static ANSWERS: std::cell::RefCell<std::collections::VecDeque<Option<PathBuf>>> =
        Default::default();
}

/// Makes the next file picker opened on this thread answer `path` (`None`: closed with
/// no file) at once instead of showing: the seam window tests pick files through.
pub fn answer_next_pick(path: Option<PathBuf>) {
    ANSWERS.with(|a| a.borrow_mut().push_back(path));
}

pub use crate::os::keep_shown_folders;

/// Native file pickers. Each runs on its own thread, so the window keeps drawing; the
/// answer is collected with [`FileDialogs::poll`].
#[derive(Default)]
pub struct FileDialogs {
    pending: Option<(Pick, Receiver<Option<PathBuf>>)>,
}

impl FileDialogs {
    /// Whether a picker is open.
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// Opens a picker for `pick`, unless one is already open.
    pub fn start(&mut self, ctx: &egui::Context, pick: Pick) {
        self.start_save(ctx, pick, String::new());
    }

    /// Opens a picker for `pick`, suggesting `file_name` when it saves a file.
    pub fn start_save(&mut self, ctx: &egui::Context, pick: Pick, file_name: String) {
        self.start_with(ctx, pick, file_name, None);
    }

    /// Opens a picker for `pick` in `folder`, when it still exists.
    pub fn start_in(&mut self, ctx: &egui::Context, pick: Pick, folder: Option<&Path>) {
        self.start_with(ctx, pick, String::new(), folder);
    }

    fn start_with(
        &mut self,
        ctx: &egui::Context,
        pick: Pick,
        file_name: String,
        folder: Option<&Path>,
    ) {
        if self.busy() {
            return;
        }
        let (tx, rx) = channel();
        if let Some(answer) = ANSWERS.with(|a| a.borrow_mut().pop_front()) {
            let _ = tx.send(answer);
            self.pending = Some((pick, rx));
            return;
        }
        let ctx = ctx.clone();
        let dialog = match pick {
            Pick::OpenProject => rfd::AsyncFileDialog::new()
                .set_title(tr!("dialog-open-project-title"))
                .add_filter(tr!("dialog-project-filter"), &["reda"]),
            Pick::NewProjectLocation => {
                rfd::AsyncFileDialog::new().set_title(tr!("dialog-location-title"))
            }
            Pick::LibraryFolder | Pick::SettingsFolder(_) => {
                rfd::AsyncFileDialog::new().set_title(tr!("dialog-library-folder-title"))
            }
            Pick::SettingsFile(_, FileRequest::ExportRules) => rfd::AsyncFileDialog::new()
                .set_title(tr!("rules-export-title"))
                .add_filter(tr!("rules-filter"), &["redarules"])
                .set_file_name(file_name),
            Pick::SettingsFile(_, FileRequest::ExportChangeList) => rfd::AsyncFileDialog::new()
                .set_title(tr!("change-list-export-title"))
                .add_filter(tr!("change-list-export-filter"), &["html", "json"])
                .set_file_name(file_name),
            Pick::SettingsFile(_, FileRequest::ImportRules) => rfd::AsyncFileDialog::new()
                .set_title(tr!("rules-import-title"))
                .add_filter(tr!("rules-filter"), &["redarules"]),
            Pick::SettingsFile(_, FileRequest::SaveDefaults) => rfd::AsyncFileDialog::new()
                .set_title(tr!("defaults-save-title"))
                .add_filter(tr!("defaults-file-filter"), &["toml"])
                .set_file_name(file_name),
            Pick::SettingsFile(_, FileRequest::LoadDefaults) => rfd::AsyncFileDialog::new()
                .set_title(tr!("defaults-load-title"))
                .add_filter(tr!("defaults-file-filter"), &["toml"]),
            Pick::SettingsFile(_, FileRequest::LibraryFile) => rfd::AsyncFileDialog::new()
                .set_title(tr!("library-file-title"))
                .add_filter(tr!("library-file-filter"), &[COLLECTION_EXTENSION]),
            Pick::Inspect => rfd::AsyncFileDialog::new()
                .set_title(tr!("inspection-title"))
                .add_filter(
                    tr!("inspection-filter"),
                    &(FileKind::ALL.iter())
                        .map(|kind| kind.extension())
                        .collect::<Vec<_>>(),
                ),
            Pick::ExportJournal => rfd::AsyncFileDialog::new()
                .set_title(tr!("journal-export-title"))
                .add_filter(tr!("journal-export-filter"), &["jsonl"])
                .set_file_name("journal.jsonl"),
            Pick::ImportSymbol => rfd::AsyncFileDialog::new()
                .set_title(tr!("import-symbol-title"))
                .add_filter(
                    tr!("import-symbol-filter"),
                    &[
                        "kicad_sym",
                        "json",
                        "zip",
                        "epro",
                        "elibz",
                        "epro2",
                        "elibz2",
                        "esym",
                    ],
                ),
            Pick::ImportFolder => rfd::AsyncFileDialog::new().set_title(tr!("import-folder-title")),
            Pick::ImportFootprint => rfd::AsyncFileDialog::new()
                .set_title(tr!("import-footprint-title"))
                .add_filter(
                    tr!("import-footprint-filter"),
                    &["kicad_mod", "json", "efoo"],
                ),
            Pick::ImportModel => rfd::AsyncFileDialog::new()
                .set_title(tr!("import-model-pick-title"))
                .add_filter(
                    tr!("step-export-filter"),
                    &["step", "stp", "stpz", "STEP", "STP"],
                ),
            Pick::ExportPdf => rfd::AsyncFileDialog::new()
                .set_title(tr!("export-pdf-title"))
                .add_filter(tr!("export-pdf-filter"), &["pdf"])
                .set_file_name(file_name),
            Pick::Relink(_, kind) => rfd::AsyncFileDialog::new()
                .set_title(tr!("relink-title", name = file_name.as_str()))
                .add_filter(tr!("relink-filter"), &[kind.extension()]),
            Pick::ImportDxf => rfd::AsyncFileDialog::new()
                .set_title(tr!("dxf-import-pick-title"))
                .add_filter(tr!("dxf-import-filter"), &["dxf", "DXF"]),
            Pick::ExportDxf => rfd::AsyncFileDialog::new()
                .set_title(tr!("dxf-export-pick-title"))
                .add_filter(tr!("dxf-import-filter"), &["dxf"])
                .set_file_name(file_name),
            Pick::ExportStep => rfd::AsyncFileDialog::new()
                .set_title(tr!("step-export-pick-title"))
                .add_filter(tr!("step-export-filter"), &["step", "stp", "stpz"])
                .set_file_name(file_name),
            Pick::SaveImage => rfd::AsyncFileDialog::new()
                .set_title(tr!("save-image-pick-title"))
                .add_filter(tr!("save-image-filter"), &["png"])
                .set_file_name(file_name),
            Pick::AttachModel => rfd::AsyncFileDialog::new()
                .set_title(tr!("model-attach-pick-title"))
                .add_filter(
                    tr!("step-export-filter"),
                    &["step", "stp", "stpz", "STEP", "STP", "json"],
                ),
            Pick::ModelPackage => {
                rfd::AsyncFileDialog::new().set_title(tr!("model-package-pick-title"))
            }
            Pick::UpgradeBackups => {
                rfd::AsyncFileDialog::new().set_title(tr!("format-upgrade-backup"))
            }
            Pick::BackupRestore => {
                rfd::AsyncFileDialog::new().set_title(tr!("backups-pick-restore"))
            }
            Pick::BackupExport => rfd::AsyncFileDialog::new().set_title(tr!("backups-pick-export")),
            Pick::UpgradeDestination => {
                rfd::AsyncFileDialog::new().set_title(tr!("format-upgrade-destination"))
            }
            Pick::DraftPhoto => rfd::AsyncFileDialog::new()
                .set_title(tr!("drafts-pick-photo"))
                .add_filter(
                    tr!("drafts-photo-filter"),
                    &["png", "jpg", "jpeg", "PNG", "JPG", "JPEG"],
                ),
            Pick::GeneratorScript => {
                rfd::AsyncFileDialog::new().set_title(tr!("drafts-pick-script"))
            }
            Pick::DraftExport => rfd::AsyncFileDialog::new()
                .set_title(tr!("drafts-pick-export"))
                .add_filter(tr!("drafts-export-filter"), &["json"])
                .set_file_name(file_name),
            Pick::SaveModel => rfd::AsyncFileDialog::new()
                .set_title(tr!("model-save-pick-title"))
                .add_filter(tr!("step-export-filter"), &["step", "stp", "stpz"])
                .set_file_name(file_name),
        };
        let dialog = match folder.filter(|f| f.is_dir()) {
            Some(folder) => dialog.set_directory(folder),
            None => dialog,
        };
        std::thread::spawn(move || {
            let picked = match pick {
                Pick::OpenProject
                | Pick::Inspect
                | Pick::ImportSymbol
                | Pick::ImportFootprint
                | Pick::ImportModel
                | Pick::Relink(..)
                | Pick::ImportDxf
                | Pick::AttachModel
                | Pick::DraftPhoto
                | Pick::GeneratorScript
                | Pick::SettingsFile(
                    _,
                    FileRequest::ImportRules | FileRequest::LoadDefaults | FileRequest::LibraryFile,
                ) => block_on(dialog.pick_file()),
                Pick::NewProjectLocation
                | Pick::LibraryFolder
                | Pick::SettingsFolder(_)
                | Pick::ModelPackage
                | Pick::UpgradeBackups
                | Pick::UpgradeDestination
                | Pick::BackupRestore
                | Pick::BackupExport
                | Pick::ImportFolder => block_on(dialog.pick_folder()),
                Pick::ExportJournal
                | Pick::ExportPdf
                | Pick::ExportDxf
                | Pick::ExportStep
                | Pick::SaveImage
                | Pick::SaveModel
                | Pick::DraftExport
                | Pick::SettingsFile(_, FileRequest::ExportRules)
                | Pick::SettingsFile(_, FileRequest::ExportChangeList)
                | Pick::SettingsFile(_, FileRequest::SaveDefaults) => block_on(dialog.save_file()),
            };
            let _ = tx.send(picked.map(|h| h.path().to_owned()));
            ctx.request_repaint();
        });
        self.pending = Some((pick, rx));
    }

    /// The picked path, once the picker closed with one.
    pub fn poll(&mut self) -> Option<(Pick, PathBuf)> {
        let (pick, rx) = self.pending.as_ref()?;
        let pick = *pick;
        match rx.try_recv() {
            Ok(path) => {
                self.pending = None;
                path.map(|p| (pick, p))
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                None
            }
        }
    }
}

/// Runs a future to completion on this thread (rfd's futures are woken by its own threads).
fn block_on<F: Future>(future: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(out) => return out,
            Poll::Pending => std::thread::park(),
        }
    }
}
